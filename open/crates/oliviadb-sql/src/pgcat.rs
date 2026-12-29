// SPDX-License-Identifier: Apache-2.0
//! The catalogs clients read: `information_schema` (SQL standard views, as PostgreSQL
//! documents them in "The Information Schema") and the parts of `pg_catalog` that
//! drivers and BI tools query for tables, columns and keys (PostgreSQL documentation,
//! "System Catalogs"). Every catalog shows only what the session's profile lets it see.

use crate::exec::{Session, Virtual};
use crate::model::TableKind;
use crate::value::{SqlType, Val};

const NS_CATALOG: u32 = 11;
const NS_INFO: u32 = 13000;
const NS_BASE: u32 = 16000;

/// The access privileges of every table and column: the owner holds SELECT (PostgreSQL 16, 5.8 "Privileges").
const ACL_SELECT: &str = "{oliviadb=r/oliviadb}";

fn t(s: &str) -> Val {
    Val::Text(s.to_string())
}

fn i(n: i64) -> Val {
    Val::Int(n)
}

fn cols(c: &[(&str, SqlType)]) -> Vec<(String, SqlType)> {
    c.iter().map(|(n, t)| (n.to_string(), *t)).collect()
}

/// The schemas of the session: one per served database it sees.
pub fn schemas(s: &Session) -> Vec<(u32, String)> {
    let mut v: Vec<String> = s.tables.iter().map(|t| t.schema.clone()).collect();
    v.sort();
    v.dedup();
    v.into_iter().enumerate().map(|(i, n)| (NS_BASE + i as u32, n)).collect()
}

fn ns_of(s: &Session, schema: &str) -> u32 {
    schemas(s).into_iter().find(|(_, n)| n == schema).map_or(0, |x| x.0)
}

const TYPES: [SqlType; 15] = [
    SqlType::Bool,
    SqlType::Bytea,
    SqlType::Int8,
    SqlType::Int2,
    SqlType::Int4,
    SqlType::Text,
    SqlType::Float8,
    SqlType::Varchar(0),
    SqlType::Bpchar(0),
    SqlType::Date,
    SqlType::Timestamptz,
    SqlType::Numeric(0, 0),
    SqlType::Timestamp,
    SqlType::Interval,
    SqlType::Int2Vector,
];

/// The rows of `pg_type`: every type a column, a result or a parameter of the projection has
/// (so a driver that looks a RowDescription OID up finds it), the array type of `interval`
/// and `name`, the type of catalog names (PostgreSQL 16 documentation, 53.65 "pg_type";
/// oids 19, 1003 and 1187 from `src/include/catalog/pg_type.dat`).
fn pg_type_rows() -> Vec<Vec<Val>> {
    let row = |oid: i64, name: &str, len: i64, elem: i64, array: i64, coll: i64| {
        vec![i(oid), t(name), i(NS_CATALOG as i64), i(len), t("b"), i(0), i(elem), i(0), i(-1), i(coll), Val::Bool(false), t(","), i(array)]
    };
    let mut rows: Vec<Vec<Val>> = TYPES
        .iter()
        .map(|ty| {
            let coll = if matches!(ty, SqlType::Varchar(_) | SqlType::Bpchar(_) | SqlType::Text) { 100 } else { 0 };
            let array = match ty {
                SqlType::Interval => 1187,
                SqlType::Text => 1009,
                _ => 0,
            };
            row(ty.oid() as i64, ty.typname(), ty.typlen() as i64, 0, array, coll)
        })
        .collect();
    rows.push(row(19, "name", 64, 0, 1003, 100));
    rows.push(row(1003, "_name", -1, 19, 0, 100));
    rows.push(row(1009, "_text", -1, 25, 0, 100));
    rows.push(row(1187, "_interval", -1, 1186, 0, 0));
    rows
}

/// The object id and name of a type of `pg_type`, from a name read as SQL identifiers, with or without
/// `pg_catalog`; the other names of a type are those of PostgreSQL 16 documentation, Table 8.1.
pub fn type_named(parts: &[String]) -> Option<(i64, String)> {
    let name = match parts {
        [name] => name,
        [schema, name] if schema == "pg_catalog" => name,
        _ => return None,
    };
    if name == "name" {
        return Some((19, "name".into()));
    }
    let name = match name.as_str() {
        "int" => "int4",
        "decimal" => "numeric",
        "float" => "float8",
        "char" => "bpchar",
        n => n,
    };
    TYPES.iter().find(|t| t.typname() == name || t.display().replace(' ', "") == name).map(|t| (t.oid() as i64, t.display()))
}

/// `pg_attribute.attstorage` of a type (PostgreSQL 16 documentation, 53.7 "pg_attribute":
/// p plain, m main, x extended; the defaults of the types, Table 8.1 and `\d+`'s Storage
/// column): variable-length types are extended, numeric main, fixed-width types plain.
fn storage(ty: SqlType) -> &'static str {
    match ty {
        SqlType::Varchar(_) | SqlType::Bpchar(_) | SqlType::Text | SqlType::Bytea => "x",
        SqlType::Numeric(..) => "m",
        _ => "p",
    }
}

/// A catalog table by (schema, name); `None` when there is no such catalog.
pub fn virtual_table(s: &Session, schema: Option<&str>, name: &str) -> Option<Virtual> {
    const T: SqlType = SqlType::Text;
    const V: SqlType = SqlType::Int2Vector;
    const I: SqlType = SqlType::Int4;
    const O: SqlType = SqlType::Int8;
    const B: SqlType = SqlType::Bool;
    let db = s.database.clone();
    match (schema, name) {
        (Some("information_schema"), "schemata") => {
            let mut rows: Vec<Vec<Val>> = schemas(s).into_iter().map(|(_, n)| vec![t(&db), t(&n), t(&s.user)]).collect();
            rows.push(vec![t(&db), t("information_schema"), t("oliviadb")]);
            rows.push(vec![t(&db), t("pg_catalog"), t("oliviadb")]);
            Some((cols(&[("catalog_name", T), ("schema_name", T), ("schema_owner", T)]), rows))
        }
        (Some("information_schema"), "tables") => Some((
            cols(&[("table_catalog", T), ("table_schema", T), ("table_name", T), ("table_type", T), ("is_insertable_into", T), ("is_typed", T)]),
            s.tables
                .iter()
                .map(|x| vec![t(&db), t(&x.schema), t(&x.name), t(if x.kind == TableKind::Base { "BASE TABLE" } else { "VIEW" }), t("NO"), t("NO")])
                .collect(),
        )),
        (Some("information_schema"), "views") => Some((
            cols(&[("table_catalog", T), ("table_schema", T), ("table_name", T), ("view_definition", T), ("is_updatable", T)]),
            s.tables
                .iter()
                .filter(|x| x.kind == TableKind::View)
                .map(|x| {
                    let definition = match (&x.view_of, &x.variant) {
                        (Some(of), _) => format!("SELECT {} FROM {of}", x.columns.iter().map(|c| c.name.as_str()).collect::<Vec<_>>().join(", ")),
                        (None, Some(v)) => {
                            format!("rows of {} whose writer recorded this variant, else whose {} is one of ({})", x.segname, v.field, v.values.join(", "))
                        }
                        (None, None) => String::new(),
                    };
                    vec![t(&db), t(&x.schema), t(&x.name), t(&definition), t("NO")]
                })
                .collect(),
        )),
        (Some("information_schema"), "columns") => {
            let mut rows = vec![];
            for x in &s.tables {
                for (n, c) in x.columns.iter().enumerate() {
                    let (len, prec, scale) = match c.ty {
                        SqlType::Varchar(l) | SqlType::Bpchar(l) if l > 0 => (i(l as i64), Val::Null, Val::Null),
                        SqlType::Numeric(p, sc) if p > 0 => (Val::Null, i(p as i64), i(sc as i64)),
                        SqlType::Int4 => (Val::Null, i(32), i(0)),
                        SqlType::Int8 => (Val::Null, i(64), i(0)),
                        _ => (Val::Null, Val::Null, Val::Null),
                    };
                    rows.push(vec![
                        t(&db),
                        t(&x.schema),
                        t(&x.name),
                        t(&c.name),
                        i(n as i64 + 1),
                        Val::Null,
                        t(if c.not_null { "NO" } else { "YES" }),
                        t(c.ty.data_type()),
                        len,
                        prec,
                        scale,
                        t(c.ty.typname()),
                        t("NO"),
                    ]);
                }
            }
            Some((
                cols(&[
                    ("table_catalog", T),
                    ("table_schema", T),
                    ("table_name", T),
                    ("column_name", T),
                    ("ordinal_position", I),
                    ("column_default", T),
                    ("is_nullable", T),
                    ("data_type", T),
                    ("character_maximum_length", I),
                    ("numeric_precision", I),
                    ("numeric_scale", I),
                    ("udt_name", T),
                    ("is_updatable", T),
                ]),
                rows,
            ))
        }
        // PostgreSQL 17, 35.13 "column_privileges": one row per column, grantor and grantee, for
        // the privileges that have column granularity. The projection is read-only (a write is
        // 25006), so the catalogs' owner holds SELECT, and no other privilege, without grant option
        // (OliviaDB/oliviadb#619): the same as `relacl` and `attacl` say (`ACL_SELECT`).
        (Some("information_schema"), "column_privileges") => {
            let mut rows = vec![];
            for x in &s.tables {
                for c in &x.columns {
                    rows.push(vec![t("oliviadb"), t("oliviadb"), t(&db), t(&x.schema), t(&x.name), t(&c.name), t("SELECT"), t("NO")]);
                }
            }
            Some((
                cols(&[
                    ("grantor", T),
                    ("grantee", T),
                    ("table_catalog", T),
                    ("table_schema", T),
                    ("table_name", T),
                    ("column_name", T),
                    ("privilege_type", T),
                    ("is_grantable", T),
                ]),
                rows,
            ))
        }
        // PostgreSQL 17, 35.57 "table_privileges": one row per table and privilege held; the owner
        // holds SELECT only, as the read-only projection has no other (see "column_privileges").
        (Some("information_schema"), "table_privileges") => Some((
            cols(&[
                ("grantor", T),
                ("grantee", T),
                ("table_catalog", T),
                ("table_schema", T),
                ("table_name", T),
                ("privilege_type", T),
                ("is_grantable", T),
                ("with_hierarchy", T),
            ]),
            s.tables.iter().map(|x| vec![t("oliviadb"), t("oliviadb"), t(&db), t(&x.schema), t(&x.name), t("SELECT"), t("NO"), t("NO")]).collect(),
        )),
        (Some("information_schema"), "table_constraints") => {
            let mut rows = vec![];
            for x in s.tables.iter().filter(|x| x.kind == TableKind::Base) {
                if !x.pk.is_empty() {
                    rows.push(vec![t(&db), t(&x.schema), t(&format!("{}_pkey", x.name)), t(&db), t(&x.schema), t(&x.name), t("PRIMARY KEY")]);
                }
                if x.fk.is_some() {
                    rows.push(vec![t(&db), t(&x.schema), t(&format!("{}_parent_fkey", x.name)), t(&db), t(&x.schema), t(&x.name), t("FOREIGN KEY")]);
                }
            }
            Some((
                cols(&[
                    ("constraint_catalog", T),
                    ("constraint_schema", T),
                    ("constraint_name", T),
                    ("table_catalog", T),
                    ("table_schema", T),
                    ("table_name", T),
                    ("constraint_type", T),
                ]),
                rows,
            ))
        }
        (Some("information_schema"), "key_column_usage") => {
            let mut rows = vec![];
            for x in s.tables.iter().filter(|x| x.kind == TableKind::Base) {
                for (n, &c) in x.pk.iter().enumerate() {
                    rows.push(vec![
                        t(&db),
                        t(&x.schema),
                        t(&format!("{}_pkey", x.name)),
                        t(&db),
                        t(&x.schema),
                        t(&x.name),
                        t(&x.columns[c].name),
                        i(n as i64 + 1),
                        Val::Null,
                    ]);
                }
                if let Some(fk) = &x.fk {
                    for (n, &c) in fk.cols.iter().enumerate() {
                        rows.push(vec![
                            t(&db),
                            t(&x.schema),
                            t(&format!("{}_parent_fkey", x.name)),
                            t(&db),
                            t(&x.schema),
                            t(&x.name),
                            t(&x.columns[c].name),
                            i(n as i64 + 1),
                            i(n as i64 + 1),
                        ]);
                    }
                }
            }
            Some((
                cols(&[
                    ("constraint_catalog", T),
                    ("constraint_schema", T),
                    ("constraint_name", T),
                    ("table_catalog", T),
                    ("table_schema", T),
                    ("table_name", T),
                    ("column_name", T),
                    ("ordinal_position", I),
                    ("position_in_unique_constraint", I),
                ]),
                rows,
            ))
        }
        // PostgreSQL 16 documentation, 35.20 "constraint_column_usage": the columns a constraint
        // uses: those of a primary key, and for a foreign key the columns it references.
        (Some("information_schema"), "constraint_column_usage") => {
            let mut rows = vec![];
            for x in s.tables.iter().filter(|x| x.kind == TableKind::Base) {
                for &c in &x.pk {
                    rows.push(vec![t(&db), t(&x.schema), t(&x.name), t(&x.columns[c].name), t(&db), t(&x.schema), t(&format!("{}_pkey", x.name))]);
                }
                if let Some(fk) = &x.fk {
                    for pc in &fk.parent_cols {
                        rows.push(vec![t(&db), t(&x.schema), t(&fk.parent), t(pc), t(&db), t(&x.schema), t(&format!("{}_parent_fkey", x.name))]);
                    }
                }
            }
            Some((
                cols(&[
                    ("table_catalog", T),
                    ("table_schema", T),
                    ("table_name", T),
                    ("column_name", T),
                    ("constraint_catalog", T),
                    ("constraint_schema", T),
                    ("constraint_name", T),
                ]),
                rows,
            ))
        }
        (Some("information_schema"), "referential_constraints") => Some((
            cols(&[
                ("constraint_catalog", T),
                ("constraint_schema", T),
                ("constraint_name", T),
                ("unique_constraint_catalog", T),
                ("unique_constraint_schema", T),
                ("unique_constraint_name", T),
                ("match_option", T),
                ("update_rule", T),
                ("delete_rule", T),
            ]),
            s.tables
                .iter()
                .filter(|x| x.kind == TableKind::Base)
                .filter_map(|x| {
                    x.fk.as_ref().map(|fk| {
                        vec![
                            t(&db),
                            t(&x.schema),
                            t(&format!("{}_parent_fkey", x.name)),
                            t(&db),
                            t(&x.schema),
                            t(&format!("{}_pkey", fk.parent)),
                            t("NONE"),
                            t("NO ACTION"),
                            t("CASCADE"),
                        ]
                    })
                })
                .collect(),
        )),
        (Some("pg_catalog") | None, "pg_namespace") => {
            let mut rows: Vec<Vec<Val>> = schemas(s).into_iter().map(|(o, n)| vec![i(o as i64), t(&n), i(10)]).collect();
            rows.push(vec![i(NS_CATALOG as i64), t("pg_catalog"), i(10)]);
            rows.push(vec![i(NS_INFO as i64), t("information_schema"), i(10)]);
            Some((cols(&[("oid", O), ("nspname", T), ("nspowner", O)]), rows))
        }
        (Some("pg_catalog") | None, "pg_class") => {
            let c = cols(&[
                ("oid", O),
                ("relname", T),
                ("relnamespace", O),
                ("relkind", T),
                ("relowner", O),
                ("reltuples", O),
                ("relpages", I),
                ("relhasindex", B),
                ("relchecks", I),
                ("relispartition", B),
                ("relam", O),
                ("relhasrules", B),
                ("relhastriggers", B),
                ("relrowsecurity", B),
                ("relforcerowsecurity", B),
                ("relpersistence", T),
                ("reloptions", T),
                ("reltablespace", O),
                ("relreplident", T),
                ("reloftype", O),
                ("relpartbound", T),
                ("relnatts", I),
                ("reltoastrelid", O),
                // 53.11 "pg_class": the access privileges, `grantee=privileges/grantor` (5.8 "Privileges":
                // `r` is SELECT). The projection is read-only, so the owner holds SELECT and nothing
                // else: ODBC's and JDBC's privilege calls then answer SELECT for a table, not every
                // privilege (OliviaDB/oliviadb#619). Not NULL: NULL is the owner's default, all of them.
                ("relacl", T),
                // 53.11 "pg_class": true when the table has children by inheritance; none here
                // (psqlodbc's column query reads it).
                ("relhassubclass", B),
            ]);
            // psql shows foreign keys only of tables with triggers (as PostgreSQL's
            // foreign keys are): set for tables with a parent or children.
            let row = |oid: u32, name: &str, ns: u32, kind: &str, index: bool, am: i64, natts: usize, trig: bool| {
                vec![
                    i(oid as i64),
                    t(name),
                    i(ns as i64),
                    t(kind),
                    i(10),
                    i(-1),
                    i(0),
                    Val::Bool(index),
                    i(0),
                    Val::Bool(false),
                    i(am),
                    Val::Bool(false),
                    Val::Bool(trig),
                    Val::Bool(false),
                    Val::Bool(false),
                    t("p"),
                    Val::Null,
                    i(0),
                    t("d"),
                    i(0),
                    Val::Null,
                    i(natts as i64),
                    i(0),
                    t(ACL_SELECT),
                    Val::Bool(false),
                ]
            };
            let mut rows = vec![];
            for x in &s.tables {
                let base = x.kind == TableKind::Base;
                let trig = base
                    && (x.fk.is_some()
                        || s.tables.iter().any(|c| c.kind == TableKind::Base && c.schema == x.schema && c.fk.as_ref().is_some_and(|f| f.parent == x.name)));
                rows.push(row(
                    x.oid,
                    &x.name,
                    ns_of(s, &x.schema),
                    if base { "r" } else { "v" },
                    base && !x.pk.is_empty(),
                    if base { 2 } else { 0 },
                    x.columns.len(),
                    trig,
                ));
                if base && !x.pk.is_empty() {
                    rows.push(row(x.oid + 1, &format!("{}_pkey", x.name), ns_of(s, &x.schema), "i", false, 403, x.pk.len(), false));
                }
            }
            Some((c, rows))
        }
        (Some("pg_catalog") | None, "pg_attribute") => {
            let mut rows = vec![];
            for x in &s.tables {
                for (n, c) in x.columns.iter().enumerate() {
                    let coll = if matches!(c.ty, SqlType::Varchar(_) | SqlType::Bpchar(_) | SqlType::Text) { 100 } else { 0 };
                    rows.push(vec![
                        i(x.oid as i64),
                        t(&c.name),
                        i(c.ty.oid() as i64),
                        i(n as i64 + 1),
                        i(c.ty.typmod() as i64),
                        Val::Bool(c.not_null),
                        Val::Bool(false),
                        Val::Bool(false),
                        i(c.ty.typlen() as i64),
                        i(coll),
                        t(""),
                        t(""),
                        t(storage(c.ty)),
                        t(""),
                        i(-1),
                        t(ACL_SELECT),
                    ]);
                }
                if x.kind == TableKind::Base && !x.pk.is_empty() {
                    for (n, &c) in x.pk.iter().enumerate() {
                        let col = &x.columns[c];
                        rows.push(vec![
                            i(x.oid as i64 + 1),
                            t(&col.name),
                            i(col.ty.oid() as i64),
                            i(n as i64 + 1),
                            i(col.ty.typmod() as i64),
                            Val::Bool(true),
                            Val::Bool(false),
                            Val::Bool(false),
                            i(col.ty.typlen() as i64),
                            i(0),
                            t(""),
                            t(""),
                            t(storage(col.ty)),
                            t(""),
                            i(-1),
                            t(ACL_SELECT),
                        ]);
                    }
                }
            }
            Some((
                cols(&[
                    ("attrelid", O),
                    ("attname", T),
                    ("atttypid", O),
                    ("attnum", I),
                    ("atttypmod", I),
                    ("attnotnull", B),
                    ("attisdropped", B),
                    ("atthasdef", B),
                    ("attlen", I),
                    ("attcollation", O),
                    ("attidentity", T),
                    ("attgenerated", T),
                    ("attstorage", T),
                    ("attcompression", T),
                    ("attstattarget", I),
                    // 53.7 "pg_attribute": column privileges, the owner's SELECT as in relacl (not NULL:
                    // pgJDBC reads NULL as the owner's default, all privileges).
                    ("attacl", T),
                ]),
                rows,
            ))
        }
        (Some("pg_catalog") | None, "pg_index") => Some((
            cols(&[
                ("indexrelid", O),
                ("indrelid", O),
                ("indnatts", I),
                ("indisprimary", B),
                ("indisunique", B),
                ("indisclustered", B),
                ("indisvalid", B),
                ("indisreplident", B),
                ("indkey", V),
                // 53.27 "pg_index": the number of key columns (those that are not INCLUDE columns):
                // all of them here, as indnatts.
                ("indnkeyatts", I),
                // 53.27 "pg_index": per-column flag bits (B-tree: DESC, NULLS FIRST); a primary key
                // ascends with the default null order, so every flag is 0 (psqlodbc's SQLStatistics).
                ("indoption", V),
                // 53.27 "pg_index": NULLS NOT DISTINCT, partial predicate, operator classes (SQLAlchemy).
                ("indnullsnotdistinct", B),
                ("indpred", T),
                ("indclass", T),
            ]),
            s.tables
                .iter()
                .filter(|x| x.kind == TableKind::Base && !x.pk.is_empty())
                .map(|x| {
                    let key = x.pk.iter().map(|c| (c + 1).to_string()).collect::<Vec<_>>().join(" ");
                    vec![
                        i(x.oid as i64 + 1),
                        i(x.oid as i64),
                        i(x.pk.len() as i64),
                        Val::Bool(true),
                        Val::Bool(true),
                        Val::Bool(false),
                        Val::Bool(true),
                        Val::Bool(false),
                        t(&key),
                        i(x.pk.len() as i64),
                        t(&x.pk.iter().map(|_| "0").collect::<Vec<_>>().join(" ")),
                        Val::Bool(false),
                        Val::Null,
                        t(""),
                    ]
                })
                .collect(),
        )),
        (Some("pg_catalog") | None, "pg_constraint") => {
            let mut rows = vec![];
            for x in s.tables.iter().filter(|x| x.kind == TableKind::Base) {
                let ns = ns_of(s, &x.schema) as i64;
                let arr = |v: &[usize]| format!("{{{}}}", v.iter().map(|c| (c + 1).to_string()).collect::<Vec<_>>().join(","));
                if !x.pk.is_empty() {
                    rows.push(vec![
                        i(pk_oid(x.oid) as i64),
                        t(&format!("{}_pkey", x.name)),
                        i(ns),
                        t("p"),
                        i(x.oid as i64),
                        i(x.oid as i64 + 1),
                        i(0),
                        Val::Bool(false),
                        Val::Bool(false),
                        t(&arr(&x.pk)),
                        Val::Null,
                        i(0),
                        Val::Bool(true),
                        // PostgreSQL 18, catalog pg_constraint (postgresql.org/docs/18/catalog-pg-constraint.html):
                        // enforced; not a non-inheritable constraint; defined locally; no inheritance ancestors.
                        Val::Bool(true),
                        Val::Bool(false),
                        Val::Bool(true),
                        i(0),
                        i(0),
                    ]);
                }
                if let Some(fk) = &x.fk
                    && let Some(p) = s.tables.iter().find(|p| p.kind == TableKind::Base && p.schema == x.schema && p.name == fk.parent)
                {
                    let pcols: Vec<usize> = fk.parent_cols.iter().filter_map(|n| p.col(n)).collect();
                    rows.push(vec![
                        i(pk_oid(x.oid) as i64 + 1),
                        t(&format!("{}_parent_fkey", x.name)),
                        i(ns),
                        t("f"),
                        i(x.oid as i64),
                        i(p.oid as i64 + 1),
                        i(p.oid as i64),
                        Val::Bool(false),
                        Val::Bool(false),
                        t(&arr(&fk.cols)),
                        t(&arr(&pcols)),
                        i(0),
                        Val::Bool(true),
                        // PostgreSQL 18, catalog pg_constraint (postgresql.org/docs/18/catalog-pg-constraint.html):
                        // enforced; not a non-inheritable constraint; defined locally; no inheritance ancestors.
                        Val::Bool(true),
                        Val::Bool(false),
                        Val::Bool(true),
                        i(0),
                        i(0),
                    ]);
                }
            }
            Some((
                cols(&[
                    ("oid", O),
                    ("conname", T),
                    ("connamespace", O),
                    ("contype", T),
                    ("conrelid", O),
                    ("conindid", O),
                    ("confrelid", O),
                    ("condeferrable", B),
                    ("condeferred", B),
                    ("conkey", T),
                    ("confkey", T),
                    ("conparentid", O),
                    ("convalidated", B),
                    ("conenforced", B),
                    ("connoinherit", B),
                    ("conislocal", B),
                    ("coninhcount", I),
                    ("contypid", O),
                ]),
                rows,
            ))
        }
        (Some("pg_catalog") | None, "pg_inherits") => Some((cols(&[("inhrelid", O), ("inhparent", O), ("inhseqno", I), ("inhdetachpending", B)]), vec![])),
        (Some("pg_catalog") | None, "pg_trigger") => {
            Some((cols(&[("oid", O), ("tgrelid", O), ("tgname", T), ("tgisinternal", B), ("tgenabled", T), ("tgparentid", O)]), vec![]))
        }
        (Some("pg_catalog") | None, "pg_rewrite") => Some((cols(&[("oid", O), ("ev_class", O), ("rulename", T), ("ev_type", T), ("ev_enabled", T)]), vec![])),
        (Some("pg_catalog") | None, "pg_policy") => Some((
            cols(&[("oid", O), ("polrelid", O), ("polname", T), ("polpermissive", B), ("polroles", T), ("polcmd", T), ("polqual", T), ("polwithcheck", T)]),
            vec![],
        )),
        (Some("pg_catalog") | None, "pg_statistic_ext") => {
            Some((cols(&[("oid", O), ("stxrelid", O), ("stxname", T), ("stxnamespace", O), ("stxkind", T), ("stxkeys", T), ("stxstattarget", I)]), vec![]))
        }
        // pg_extension (https://www.postgresql.org/docs/16/catalog-pg-extension.html): the projection has no extensions (psql \dx).
        (Some("pg_catalog") | None, "pg_extension") => {
            Some((cols(&[("oid", O), ("extname", T), ("extowner", O), ("extnamespace", O), ("extrelocatable", B), ("extversion", T)]), vec![]))
        }
        // PostgreSQL 16 documentation, Chapter 54 "System Views", pg_available_extensions (also the
        // function of that name psql 19's `\dx` calls): name, default_version, installed_version,
        // comment. The projection has no extensions.
        (Some("pg_catalog") | None, "pg_available_extensions") => {
            Some((cols(&[("name", T), ("default_version", T), ("installed_version", T), ("comment", T)]), vec![]))
        }
        // Chapter 54, pg_matviews: the projection has no materialized views.
        (Some("pg_catalog") | None, "pg_matviews") => Some((
            cols(&[("schemaname", T), ("matviewname", T), ("matviewowner", T), ("tablespace", T), ("hasindexes", B), ("ispopulated", B), ("definition", T)]),
            vec![],
        )),
        (Some("pg_catalog") | None, "pg_publication") => Some((cols(&[("oid", O), ("pubname", T), ("puballtables", B), ("pubviaroot", B)]), vec![])),
        (Some("pg_catalog") | None, "pg_publication_rel") => Some((cols(&[("oid", O), ("prpubid", O), ("prrelid", O), ("prqual", T), ("prattrs", T)]), vec![])),
        (Some("pg_catalog") | None, "pg_publication_namespace") => Some((cols(&[("oid", O), ("pnpubid", O), ("pnnspid", O)]), vec![])),
        (Some("pg_catalog") | None, "pg_foreign_table") => Some((cols(&[("ftrelid", O), ("ftserver", O), ("ftoptions", T)]), vec![])),
        // 53.21 "pg_roles": the catalogs' owner and the session's own role; no attribute
        // beyond logging in (the SQL projection has no CREATE ROLE).
        (Some("pg_catalog") | None, "pg_roles") => {
            let role = |oid: i64, n: &str| {
                vec![
                    i(oid),
                    t(n),
                    Val::Bool(false),
                    Val::Bool(true),
                    Val::Bool(false),
                    Val::Bool(false),
                    Val::Bool(true),
                    i(-1),
                    Val::Null,
                    Val::Bool(false),
                    Val::Bool(false),
                ]
            };
            let mut rows = vec![role(10, "oliviadb")];
            if s.user != "oliviadb" {
                rows.push(role(16100, &s.user));
            }
            Some((
                cols(&[
                    ("oid", O),
                    ("rolname", T),
                    ("rolsuper", B),
                    ("rolinherit", B),
                    ("rolcreaterole", B),
                    ("rolcreatedb", B),
                    ("rolcanlogin", B),
                    ("rolconnlimit", I),
                    ("rolvaliduntil", T),
                    ("rolreplication", B),
                    ("rolbypassrls", B),
                ]),
                rows,
            ))
        }
        (Some("pg_catalog") | None, "pg_user") => {
            let mut rows = vec![vec![t("oliviadb"), i(10), Val::Bool(false)]];
            if s.user != "oliviadb" {
                rows.push(vec![t(&s.user), i(16100), Val::Bool(false)]);
            }
            Some((cols(&[("usename", T), ("usesysid", O), ("usesuper", B)]), rows))
        }
        // Foreign keys one row per column, in the shape of JDBC's DatabaseMetaData
        // getImportedKeys (pgJDBC's query is rewritten onto it, see `normalize`).
        (Some("pg_catalog"), "oliviadb_foreign_keys") => {
            let mut rows = vec![];
            for x in s.tables.iter().filter(|x| x.kind == TableKind::Base) {
                let Some(fk) = &x.fk else { continue };
                for (n, (&c, pc)) in fk.cols.iter().zip(&fk.parent_cols).enumerate() {
                    rows.push(vec![
                        t(&db),
                        t(&x.schema),
                        t(&fk.parent),
                        t(pc),
                        t(&db),
                        t(&x.schema),
                        t(&x.name),
                        t(&x.columns[c].name),
                        i(n as i64 + 1),
                        // No action on update; a parent's deletion deletes its children.
                        i(3),
                        i(0),
                        t(&format!("{}_parent_fkey", x.name)),
                        t(&format!("{}_pkey", fk.parent)),
                        i(7),
                    ]);
                }
            }
            let names = [
                "PKTABLE_CAT",
                "PKTABLE_SCHEM",
                "PKTABLE_NAME",
                "PKCOLUMN_NAME",
                "FKTABLE_CAT",
                "FKTABLE_SCHEM",
                "FKTABLE_NAME",
                "FKCOLUMN_NAME",
                "KEY_SEQ",
                "UPDATE_RULE",
                "DELETE_RULE",
                "FK_NAME",
                "PK_NAME",
                "DEFERRABILITY",
            ];
            Some((names.iter().enumerate().map(|(k, n)| (n.to_string(), if [8, 9, 10, 13].contains(&k) { I } else { T })).collect(), rows))
        }
        // PostgreSQL 16 documentation, 9.26.4 "System Catalog Information Functions":
        // pg_get_keywords() returns word, catcode, barelabel, catdesc, baredesc. The
        // descriptions use the wording of Appendix C, "SQL Key Words" (the page calls them
        // "possibly-localized" and gives no text).
        (Some("pg_catalog") | None, "pg_get_keywords") => Some((
            cols(&[("word", T), ("catcode", T), ("barelabel", B), ("catdesc", T), ("baredesc", T)]),
            crate::keywords::KEYWORDS
                .iter()
                .map(|(w, c, bare)| {
                    let desc = match c {
                        'U' => "non-reserved",
                        'C' => "non-reserved (cannot be function or type)",
                        'T' => "reserved (can be function or type)",
                        _ => "reserved",
                    };
                    vec![t(w), t(&c.to_string()), Val::Bool(*bare), t(desc), t(if *bare { "can be bare label" } else { "requires AS" })]
                })
                .collect(),
        )),
        // PostgreSQL 16 documentation, 37.47 "sequences" and 54.23 "pg_sequences": the
        // projection has no sequences, so both views have their columns and no rows.
        (Some("information_schema"), "sequences") => Some((
            cols(&[
                ("sequence_catalog", T),
                ("sequence_schema", T),
                ("sequence_name", T),
                ("data_type", T),
                ("numeric_precision", I),
                ("numeric_precision_radix", I),
                ("numeric_scale", I),
                ("start_value", T),
                ("minimum_value", T),
                ("maximum_value", T),
                ("increment", T),
                ("cycle_option", T),
            ]),
            vec![],
        )),
        (Some("pg_catalog") | None, "pg_sequences") => Some((
            cols(&[
                ("schemaname", T),
                ("sequencename", T),
                ("sequenceowner", T),
                ("data_type", T),
                ("start_value", O),
                ("min_value", O),
                ("max_value", O),
                ("increment_by", O),
                ("cycle", B),
                ("cache_size", O),
                ("last_value", O),
            ]),
            vec![],
        )),
        // PostgreSQL 16 documentation, 53.47 "pg_sequence"
        // (https://www.postgresql.org/docs/16/catalog-pg-sequence.html): SQLAlchemy's column
        // reflection joins it; no sequences, so no rows.
        (Some("pg_catalog") | None, "pg_sequence") => Some((
            cols(&[("seqrelid", O), ("seqtypid", O), ("seqstart", O), ("seqincrement", O), ("seqmax", O), ("seqmin", O), ("seqcache", O), ("seqcycle", B)]),
            vec![],
        )),
        (Some("pg_catalog") | None, "pg_attrdef") => Some((cols(&[("oid", O), ("adrelid", O), ("adnum", I), ("adbin", T)]), vec![])),
        (Some("pg_catalog") | None, "pg_collation") => {
            Some((cols(&[("oid", O), ("collname", T), ("collnamespace", O)]), vec![vec![i(100), t("default"), i(NS_CATALOG as i64)]]))
        }
        (Some("pg_catalog") | None, "pg_type") => Some((
            cols(&[
                ("oid", O),
                ("typname", T),
                ("typnamespace", O),
                ("typlen", I),
                ("typtype", T),
                ("typrelid", O),
                ("typelem", O),
                ("typbasetype", O),
                ("typtypmod", I),
                ("typcollation", O),
                ("typnotnull", B),
                ("typdelim", T),
                ("typarray", O),
            ]),
            pg_type_rows(),
        )),
        (Some("pg_catalog") | None, "pg_am") => Some((cols(&[("oid", O), ("amname", T)]), vec![vec![i(2), t("heap")], vec![i(403), t("btree")]])),
        // PostgreSQL 16 documentation, 53.55 "pg_tablespace": default tablespace only (reltablespace is 0).
        (Some("pg_catalog") | None, "pg_tablespace") => Some((cols(&[("oid", O), ("spcname", T), ("spcowner", O), ("spcacl", T), ("spcoptions", T)]), vec![])),
        // PostgreSQL 16 documentation, 53.33 "pg_opclass": no non-default operator classes.
        (Some("pg_catalog") | None, "pg_opclass") => Some((
            cols(&[
                ("oid", O),
                ("opcmethod", O),
                ("opcname", T),
                ("opcnamespace", O),
                ("opcowner", O),
                ("opcfamily", O),
                ("opcintype", O),
                ("opcdefault", B),
                ("opckeytype", O),
            ]),
            vec![],
        )),
        // PostgreSQL 16 documentation, 53.20 "pg_enum": the projection defines no enum types.
        (Some("pg_catalog") | None, "pg_enum") => Some((cols(&[("oid", O), ("enumtypid", O), ("enumsortorder", SqlType::Float8), ("enumlabel", T)]), vec![])),
        // Primary-key and unique constraints in the shape SQLAlchemy 2's PostgreSQL dialect reads
        // (`_constraint_query`, rewritten onto this in `normalize`): `cols` is `text[]` (oid 1009).
        (Some("pg_catalog"), "oliviadb_constraints") => {
            let rows = s
                .tables
                .iter()
                .filter(|x| x.kind == TableKind::Base && !x.pk.is_empty())
                .map(|x| {
                    let cols_arr = format_pg_text_array(x.pk.iter().map(|&c| Some(x.columns[c].name.as_str())));
                    vec![i(x.oid as i64), t(&cols_arr), t(&format!("{}_pkey", x.name)), t("p"), Val::Null, i(x.pk.len() as i64), Val::Bool(false)]
                })
                .collect();
            Some((
                cols(&[
                    ("conrelid", O),
                    ("cols", SqlType::TextArray),
                    ("conname", T),
                    ("contype", T),
                    ("description", T),
                    ("indnkeyatts", I),
                    ("indnullsnotdistinct", B),
                ]),
                rows,
            ))
        }
        // Non-primary indexes in the shape SQLAlchemy 2's PostgreSQL dialect reads (`_index_query`,
        // rewritten onto this in `normalize`): the projection has only primary-key indexes.
        (Some("pg_catalog"), "oliviadb_non_pk_indexes") => Some((
            cols(&[
                ("indrelid", O),
                ("relname", T),
                ("indisunique", B),
                ("indisvalid", B),
                ("has_constraint", B),
                ("indoption", V),
                ("reloptions", SqlType::TextArray),
                ("relam", O),
                ("filter_definition", T),
                ("indnkeyatts", I),
                ("indnullsnotdistinct", B),
                ("elements", SqlType::TextArray),
                ("elements_is_expr", T),
                ("elements_opclass", T),
            ]),
            vec![],
        )),
        // PostgreSQL 16 documentation, 53.15 "pg_database": the one served database, owned by
        // the owner of the catalogs (oid 10), UTF8 (encoding 6), libc provider `c`, C
        // collation, no ICU settings and no access list.
        (Some("pg_catalog") | None, "pg_database") => Some((
            cols(&[
                ("oid", O),
                ("datname", T),
                ("datdba", O),
                ("encoding", I),
                ("datlocprovider", T),
                ("datcollate", T),
                ("datctype", T),
                ("daticulocale", T),
                ("daticurules", T),
                ("datacl", T),
                ("datallowconn", B),
            ]),
            vec![vec![i(16300), t(&db), i(10), i(6), t("c"), t("C"), t("C"), Val::Null, Val::Null, Val::Null, Val::Bool(true)]],
        )),
        // PostgreSQL 16 documentation, Chapter 54 "System Views", pg_tables: one row per base
        // table, owned by the catalogs' owner, in the default tablespace (NULL), with an index
        // (the primary key) where the table has one; no rules, triggers or row security.
        // BI and ETL tools list tables from it.
        (Some("pg_catalog") | None, "pg_tables") => Some((
            cols(&[
                ("schemaname", T),
                ("tablename", T),
                ("tableowner", T),
                ("tablespace", T),
                ("hasindexes", B),
                ("hasrules", B),
                ("hastriggers", B),
                ("rowsecurity", B),
            ]),
            s.tables
                .iter()
                .filter(|x| x.kind == TableKind::Base)
                .map(|x| vec![t(&x.schema), t(&x.name), t(&db), Val::Null, Val::Bool(!x.pk.is_empty()), Val::Bool(false), Val::Bool(false), Val::Bool(false)])
                .collect(),
        )),
        // "pg_views": the projection has no views.
        (Some("pg_catalog") | None, "pg_views") => Some((cols(&[("schemaname", T), ("viewname", T), ("viewowner", T), ("definition", T)]), vec![])),
        // 53.9 "pg_proc": the projection defines no functions.
        (Some("pg_catalog") | None, "pg_proc") => Some((
            cols(&[
                ("oid", O),
                ("pronamespace", O),
                ("proname", T),
                ("prokind", T),
                ("prorettype", O),
                // 53.9 "pg_proc": set-returning, number of input arguments, their types, and the
                // argument lists (psqlodbc's SQLProcedureColumns reads them); no rows, no values.
                ("proretset", B),
                ("pronargs", I),
                ("proargtypes", T),
                ("proallargtypes", T),
                ("proargmodes", T),
                ("proargnames", T),
            ]),
            vec![],
        )),
        // Index rows in the shape of JDBC's DatabaseMetaData.getIndexInfo (pgJDBC's query is
        // rewritten onto it, see `normalize`): the primary key of each table, one row per
        // column; TYPE 3 is tableIndexOther, the keys ascend.
        (Some("pg_catalog"), "oliviadb_index_info") => {
            let mut rows = vec![];
            for x in s.tables.iter().filter(|x| x.kind == TableKind::Base && !x.pk.is_empty()) {
                for (n, &c) in x.pk.iter().enumerate() {
                    rows.push(vec![
                        t(&db),
                        t(&x.schema),
                        t(&x.name),
                        Val::Bool(false),
                        Val::Null,
                        t(&format!("{}_pkey", x.name)),
                        i(3),
                        i(n as i64 + 1),
                        t(&x.columns[c].name),
                        t("A"),
                        i(0),
                        i(1),
                        Val::Null,
                        Val::Null,
                    ]);
                }
            }
            let names = [
                "TABLE_CAT",
                "TABLE_SCHEM",
                "TABLE_NAME",
                "NON_UNIQUE",
                "INDEX_QUALIFIER",
                "INDEX_NAME",
                "TYPE",
                "ORDINAL_POSITION",
                "COLUMN_NAME",
                "ASC_OR_DESC",
                "CARDINALITY",
                "PAGES",
                "FILTER_CONDITION",
                "REMARKS",
            ];
            let ty = |k: usize| match k {
                3 => B,
                6 | 7 => I,
                10 => O,
                11 => I,
                _ => T,
            };
            Some((names.iter().enumerate().map(|(k, n)| (n.to_string(), ty(k))).collect(), rows))
        }
        (Some("pg_catalog") | None, "pg_description") => Some((cols(&[("objoid", O), ("classoid", O), ("objsubid", I), ("description", T)]), vec![])),
        (Some("pg_catalog") | None, "pg_settings") => {
            let names = [
                "server_version",
                "server_version_num",
                "max_index_keys",
                "max_identifier_length",
                "client_encoding",
                "standard_conforming_strings",
                "transaction_read_only",
                "search_path",
                "statement_timeout",
                "oliviadb.role",
                "oliviadb.version",
                "oliviadb.lag_ms",
            ];
            // `pg_settings.setting` is the number in the setting's base unit, milliseconds, not SHOW's text.
            let setting = |n: &str| if n == "statement_timeout" { Ok(s.statement_limit().0.unwrap_or(0).to_string()) } else { s.show(n) };
            Some((cols(&[("name", T), ("setting", T)]), names.iter().filter_map(|n| setting(n).ok().map(|v| vec![t(n), t(&v)])).collect()))
        }
        _ => None,
    }
}

/// Catalog queries of known clients that use SQL outside the subset and ask about
/// objects OliviaDB never has (publications, triggers): answered with no rows and the
/// columns the client reads. `None`: not such a query.
pub fn psql(_s: &Session, q: &str) -> Option<Result<crate::exec::ResultSet, String>> {
    let n = empty_catalog_query(q)?;
    Some(Ok(crate::exec::ResultSet {
        cols: (0..n).map(|i| (if i == 0 { "pubname".to_string() } else { "?column?".into() }, SqlType::Text)).collect(),
        rows: vec![],
        tag: "SELECT 0".into(),
    }))
}

/// The number of columns of a catalog query `psql` answers with no rows, or `None`.
/// psql from release 19 starts each query of its describe commands with a comment that says
/// what it reads (`/* Get publications that publish this table */`); the comments are
/// skipped before the query is recognised, as the server's lexer skips them ("Lexical
/// Structure", 4.1.5 Comments).
fn empty_catalog_query(q: &str) -> Option<usize> {
    let flat: String = skip_comments(q).split_whitespace().collect::<Vec<_>>().join(" ");
    // psql's \d: the publications a table is in (three columns from PostgreSQL 15 on).
    if flat.starts_with("SELECT pubname , NULL , NULL FROM pg_catalog.pg_publication p") {
        return Some(3);
    }
    if flat.starts_with("SELECT pubname FROM pg_catalog.pg_publication p") {
        return Some(1);
    }
    // psql's \d: a table's triggers (OliviaDB has none).
    if flat.starts_with("SELECT t.tgname, pg_catalog.pg_get_triggerdef(") {
        return Some(5);
    }
    None
}

/// `q` without the comments before its first token: `-- ...` to the end of the line and
/// `/* ... */` (PostgreSQL documentation, "Lexical Structure", 4.1.5 Comments,
/// https://www.postgresql.org/docs/current/sql-syntax-lexical.html#SQL-SYNTAX-COMMENTS).
fn skip_comments(q: &str) -> &str {
    let mut q = q.trim_start();
    loop {
        if let Some(r) = q.strip_prefix("--") {
            q = r.find('\n').map_or("", |e| &r[e + 1..]).trim_start();
        } else if let Some(r) = q.strip_prefix("/*") {
            // Block comments nest (4.1.5): count the openings and closings.
            let (mut depth, b) = (1usize, r.as_bytes());
            let mut i = 0;
            while i < b.len() && depth > 0 {
                if b[i..].starts_with(b"/*") {
                    depth += 1;
                    i += 2;
                } else if b[i..].starts_with(b"*/") {
                    depth -= 1;
                    i += 2;
                } else {
                    i += 1;
                }
            }
            q = r[i..].trim_start();
        } else {
            return q;
        }
    }
}

/// A query of a known client with constructs OliviaDB answers more simply: psql asks for the
/// foreign keys that reference a table or its partition ancestors; OliviaDB tables have none,
/// so `IN (SELECT pg_partition_ancestors(t) UNION ALL VALUES (t))` is `= t`.
///
/// pgJDBC's `DatabaseMetaData` key queries (generate_series, array subscripts) come
/// from the projection's own key catalogs. `getPrimaryKeys` expands constraint key arrays with
/// `information_schema._pg_expandarray`; the same rows come from
/// `information_schema.key_column_usage`, keeping the driver's parameters.
pub fn normalize(q: &str) -> String {
    let mut replaced = false;
    let mut flat: String = q.split_whitespace().collect::<Vec<_>>().join(" ");
    // psqlodbc writes the qualified operator in lower case; the shapes below are matched on pgJDBC's.
    if flat.contains("operator(pg_catalog.=)") {
        flat = flat.replace("operator(pg_catalog.=)", "OPERATOR(pg_catalog.=)");
        replaced = true;
    }
    // Parts of psql's describe queries over arrays and sub-selects of catalogs that hold
    // nothing here (no storage options, no TOAST tables, no policies): the value they
    // compute is NULL. (psql 16 `\d+`, PostgreSQL's src/bin/psql/describe.c.)
    for part in [
        "pg_catalog.array_to_string(c.reloptions || array(select 'toast.' || x from pg_catalog.unnest(tc.reloptions) x), ', ')",
        "pg_catalog.array_to_string(array(select rolname from pg_catalog.pg_roles where oid = any (pol.polroles) order by 1),',')",
    ] {
        if flat.contains(part) {
            flat = flat.replace(part, "NULL");
            replaced = true;
        }
    }
    let param_after = |pat: &str| -> Option<String> {
        let a = flat.find(pat)? + pat.len();
        let rest = flat[a..].trim_start();
        // A parameter (`$1`), or a literal as drivers before pgJDBC 42.7.5 write them.
        if let Some(l) = rest.strip_prefix('\'') {
            let end = l.find('\'')?;
            return Some(format!("'{}'", &l[..end]));
        }
        Some(rest.chars().take_while(|c| *c == '$' || c.is_ascii_digit()).collect())
    };
    let lit = |pat: &str| param_after(pat).filter(|p| !p.is_empty());
    // pgJDBC's getImportedKeys, getExportedKeys and getCrossReference.
    // Drivers before 42.7.5 leave the column names unquoted and compare with a plain `=`.
    if flat.contains("pg_catalog.generate_series(1, ")
        && flat.contains("con.contype = 'f'")
        && (flat.contains("AS \"PKTABLE_CAT\"") || flat.contains("AS PKTABLE_CAT"))
    {
        let mut w = "true".to_string();
        for (pat, col) in [
            ("pkn.nspname OPERATOR(pg_catalog.=)", "PKTABLE_SCHEM"),
            ("pkc.relname OPERATOR(pg_catalog.=)", "PKTABLE_NAME"),
            ("fkn.nspname OPERATOR(pg_catalog.=)", "FKTABLE_SCHEM"),
            ("fkc.relname OPERATOR(pg_catalog.=)", "FKTABLE_NAME"),
        ] {
            let plain = pat.replace("OPERATOR(pg_catalog.=)", "=");
            if let Some(p) = param_after(pat).or_else(|| param_after(&plain)).filter(|p| !p.is_empty()) {
                w += &format!(" AND \"{col}\" = {p}");
            }
        }
        let order = if flat.contains("ORDER BY pkn.nspname") {
            "\"PKTABLE_SCHEM\", \"PKTABLE_NAME\", \"FK_NAME\", \"KEY_SEQ\""
        } else {
            "\"FKTABLE_SCHEM\", \"FKTABLE_NAME\", \"FK_NAME\", \"KEY_SEQ\""
        };
        return format!("SELECT * FROM pg_catalog.oliviadb_foreign_keys WHERE {w} ORDER BY {order}");
    }
    // psqlodbc's SQLForeignKeys: its query expands `conkey` with `generate_series` and subscripts;
    // the same rows are in `oliviadb_foreign_keys` (the driver's filters on the table named by
    // `confrelid` / `conrelid` carry over).
    // psqlodbc 18.00.0009 writes `pg_catalog.generate_series(pg_catalog.array_lower(...`.
    if (flat.contains("generate_series(array_lower(conkey, 1)") || flat.contains("generate_series(pg_catalog.array_lower(conkey, 1)"))
        && flat.contains("contype OPERATOR(pg_catalog.=) 'f'")
    {
        let mut w = "true".to_string();
        let side = if flat.contains("confrelid = c.oid") { "PK" } else { "FK" };
        if let Some(p) = lit("and relname OPERATOR(pg_catalog.=)") {
            w += &format!(" AND \"{side}TABLE_NAME\" = {p}");
        }
        if let Some(p) = lit("and n.nspname OPERATOR(pg_catalog.=)") {
            w += &format!(" AND \"{side}TABLE_SCHEM\" = {p}");
        }
        return format!("SELECT * FROM pg_catalog.oliviadb_foreign_keys WHERE {w} ORDER BY \"FKTABLE_SCHEM\", \"FKTABLE_NAME\", \"FK_NAME\", \"KEY_SEQ\"");
    }
    // pgJDBC's getIndexInfo: the primary keys, from `oliviadb_index_info`, with the driver's
    // parameters (schema, table) and its `unique` flag.
    if flat.contains("information_schema._pg_expandarray(i.indkey)") && flat.contains("ASC_OR_DESC") {
        let mut w = "true".to_string();
        // Drivers before 42.7.5 write the comparisons as `n.nspname = $1`.
        for (pat, plain, col) in
            [("n.nspname OPERATOR(pg_catalog.=)", "n.nspname =", "TABLE_SCHEM"), ("ct.relname OPERATOR(pg_catalog.=)", "ct.relname =", "TABLE_NAME")]
        {
            if let Some(p) = param_after(pat).filter(|p| !p.is_empty()).or_else(|| param_after(plain).filter(|p| !p.is_empty())) {
                w += &format!(" AND \"{col}\" = {p}");
            }
        }
        if flat.contains("AND i.indisunique") {
            w += " AND \"NON_UNIQUE\" = false";
        }
        return format!("SELECT * FROM pg_catalog.oliviadb_index_info WHERE {w} ORDER BY \"NON_UNIQUE\", \"TYPE\", \"INDEX_NAME\", \"ORDINAL_POSITION\"");
    }
    // pgJDBC 42.7.5 to 42.7.14 `getPrimaryKeys`: the key parts through
    // `(information_schema._pg_expandarray(i.indkey)).n` (a field of a function's composite result),
    // the primary key flagged by `i.indisprimary`; the same rows come from `key_column_usage`.
    if flat.contains("(information_schema._pg_expandarray(i.indkey)).n AS KEY_SEQ") && flat.contains("result.A_ATTNUM = (result.KEYS).x") {
        let mut w = "constraint_name LIKE '%\\_pkey'".to_string();
        if let Some(p) = param_after("AND n.nspname =").filter(|p| !p.is_empty()) {
            w += &format!(" AND table_schema = {p}");
        }
        if let Some(p) = param_after("AND ct.relname =").filter(|p| !p.is_empty()) {
            w += &format!(" AND table_name = {p}");
        }
        return format!(
            "SELECT table_catalog AS \"TABLE_CAT\", table_schema AS \"TABLE_SCHEM\", table_name AS \"TABLE_NAME\", column_name AS \"COLUMN_NAME\", ordinal_position AS \"KEY_SEQ\", constraint_name AS \"PK_NAME\" FROM information_schema.key_column_usage WHERE {w} ORDER BY table_name, constraint_name, ordinal_position"
        );
    }
    // pgJDBC 42.7.5 to 42.7.14 `TypeInfoCache` (the type of a name, which `getTypeInfo`, `setObject`
    // and `getObject` use): the search path is read with `generate_series` over `current_schemas`;
    // every type of `pg_type` is in `pg_catalog`, so the lookup is by name.
    if flat.starts_with("SELECT pg_type.oid, typname FROM pg_catalog.pg_type LEFT JOIN (select ns.oid as nspoid")
        && flat.contains("generate_series(1, array_upper(current_schemas(false), 1))")
        && let Some(p) = param_after("WHERE typname =").filter(|p| !p.is_empty())
    {
        return format!("SELECT pg_type.oid, typname FROM pg_catalog.pg_type WHERE typname = {p} ORDER BY pg_type.oid DESC LIMIT 1");
    }
    if flat.contains("information_schema._pg_expandarray(con.conkey)") && flat.contains("con.contype = 'p'") {
        let mut w = "constraint_name LIKE '%\\_pkey'".to_string();
        // 42.7.14 writes `AND n.nspname = ?`, 42.7.15 the qualified operator.
        if let Some(p) = param_after("n.nspname OPERATOR(pg_catalog.=)").or_else(|| param_after("AND n.nspname =")).filter(|p| !p.is_empty()) {
            w += &format!(" AND table_schema = {p}");
        }
        if let Some(p) = param_after("ct.relname OPERATOR(pg_catalog.=)").or_else(|| param_after("AND ct.relname =")).filter(|p| !p.is_empty()) {
            w += &format!(" AND table_name = {p}");
        }
        return format!(
            "SELECT table_catalog AS \"TABLE_CAT\", table_schema AS \"TABLE_SCHEM\", table_name AS \"TABLE_NAME\", column_name AS \"COLUMN_NAME\", ordinal_position AS \"KEY_SEQ\", constraint_name AS \"PK_NAME\" FROM information_schema.key_column_usage WHERE {w} ORDER BY table_name, constraint_name, ordinal_position"
        );
    }
    // pgJDBC before 42.7.15, `getTypeInfo`: all types with their place in the search path, read
    // with `generate_series` over `current_schemas`. Every type of `pg_type` is in `pg_catalog`,
    // so the answer is `pg_type` alone.
    if flat.starts_with("SELECT typinput") && flat.contains("generate_series(1, array_upper(current_schemas(false), 1))") {
        return "SELECT (typelem <> 0 AND typlen = -1) AS is_array, typtype, typname, pg_type.oid FROM pg_catalog.pg_type ORDER BY pg_type.oid DESC".into();
    }
    // psqlodbc's SQLPrimaryKeys and SQLSpecialColumns(SQL_BEST_ROWID): the columns of the primary
    // key through the index relation's attributes and `indkey` subscripts, which the projection
    // does not have. The same rows come from `key_column_usage` (PostgreSQL 16, 35.26).
    if flat.starts_with("select ta.attname, ia.attnum, ic.relname, n.nspname, tc.relname from") && flat.contains("i.indisprimary") {
        let mut w = "constraint_name LIKE '%\\_pkey'".to_string();
        if let Some(p) = lit("n.nspname OPERATOR(pg_catalog.=)") {
            w += &format!(" AND table_schema = {p}");
        }
        if let Some(p) = lit("tc.relname OPERATOR(pg_catalog.=)") {
            w += &format!(" AND table_name = {p}");
        }
        return format!(
            "SELECT column_name, ordinal_position, constraint_name, table_schema, table_name FROM information_schema.key_column_usage WHERE {w} ORDER BY ordinal_position"
        );
    }
    if flat.starts_with("select NULL as \"SCOPE\",a.attname AS \"COLUMN_NAME\"") && flat.contains("indkey[0:") {
        let mut w = "true".to_string();
        if let Some(p) = flat.find("c.relname=").map(|a| flat[a + "c.relname=".len()..].chars().take_while(|c| *c != ' ').collect::<String>()) {
            w += &format!(" AND c.relname = {p}");
        }
        if let Some(p) = flat.find("n.nspname = ").map(|a| flat[a + "n.nspname = ".len()..].chars().take_while(|c| *c != ' ').collect::<String>()) {
            w += &format!(" AND n.nspname = {p}");
        }
        return format!(
            "SELECT NULL AS \"SCOPE\", a.attname AS \"COLUMN_NAME\", t.typname AS \"DATA_TYPE\", t.typname AS \"TYPE_NAME\", t.typlen AS \"COLUMN_SIZE\", a.attlen AS \"BUFFER_LENGTH\", CASE WHEN t.typname = 'numeric' THEN CASE WHEN a.atttypmod > -1 THEN 6 ELSE a.atttypmod::int4 END ELSE 0 END AS \"DECIMAL_DIGITS\", 1 AS \"PSEUDO_COLUMN\" FROM pg_catalog.pg_class c JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace JOIN pg_catalog.pg_attribute a ON a.attrelid = c.oid JOIN pg_catalog.pg_type t ON a.atttypid = t.oid WHERE {w} AND a.attnum > 0 AND a.attname IN (SELECT k.column_name FROM information_schema.key_column_usage k WHERE k.table_schema = n.nspname AND k.table_name = c.relname AND k.constraint_name LIKE '%\\_pkey')"
        );
    }
    // pgJDBC's type cache (`getTypeInfo` at connect): `typinput = 'array_in'::regproc` says a
    // type is an array. The projection has no `typinput` column and no array types in
    // `pg_type` (`typelem` is 0 everywhere), so the condition is the one `typelem`/`typlen`
    // describe (PostgreSQL 16, 53.65 "pg_type": typelem, typlen = -1 for varlena arrays).
    let array_in = "typinput OPERATOR(pg_catalog.=) 'pg_catalog.array_in'::regproc";
    if flat.contains(array_in) {
        return flat.replace(array_in, "(typelem <> 0 AND typlen = -1)");
    }
    // pgJDBC's getBestRowIdentifier: the columns of the table's primary key (the driver expands
    // the key array with `_pg_expandarray` and `(i.keys).x`, which the projection does not
    // have). Same columns, taken from the primary key constraint of `key_column_usage`.
    if flat.contains("(i.keys).x") && flat.contains("i.indisprimary") && flat.starts_with("SELECT a.attname, a.atttypid, atttypmod FROM") {
        let mut w = "true".to_string();
        // Drivers before 42.7.15 compare with a plain `=`; without the filter every table's key
        // would be answered.
        if let Some(p) = param_after("n.nspname OPERATOR(pg_catalog.=)").or_else(|| param_after("AND n.nspname =")).filter(|p| !p.is_empty()) {
            w += &format!(" AND n.nspname = {p}");
        }
        if let Some(p) = param_after("ct.relname OPERATOR(pg_catalog.=)").or_else(|| param_after("AND ct.relname =")).filter(|p| !p.is_empty()) {
            w += &format!(" AND ct.relname = {p}");
        }
        return format!(
            "SELECT a.attname, a.atttypid, a.atttypmod FROM pg_catalog.pg_class ct JOIN pg_catalog.pg_attribute a ON ct.oid = a.attrelid JOIN pg_catalog.pg_namespace n ON ct.relnamespace = n.oid WHERE {w} AND a.attname IN (SELECT k.column_name FROM information_schema.key_column_usage k WHERE k.table_schema = n.nspname AND k.table_name = ct.relname AND k.constraint_name LIKE '%\\_pkey') ORDER BY a.attnum"
        );
    }
    let pre = "IN (SELECT pg_catalog.pg_partition_ancestors('";
    if let Some(a) = flat.find(pre) {
        let rest = &flat[a + pre.len()..];
        if let Some(e) = rest.find("'::pg_catalog.regclass))") {
            let oid: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
            let tail = &rest[e + "'::pg_catalog.regclass))".len()..];
            return format!("{}= '{oid}'{tail}", &flat[..a]);
        }
    }
    // SQLAlchemy 2 PostgreSQL reflection: primary key and unique constraints (`_constraint_query`
    // in sqlalchemy/dialects/postgresql/base.py). Expands `pg_index.indkey` with `unnest` +
    // `generate_subscripts` and aggregates with `array_agg(... ORDER BY ...)`; answered from
    // `pg_catalog.oliviadb_constraints`, keeping the driver's `contype` and `conrelid IN (...)`.
    if flat.contains("array_agg(CAST(attr.attname AS TEXT) ORDER BY attr.ord) AS cols") && flat.contains("unnest(pg_catalog.pg_index.indkey)") {
        let mut w = "true".to_string();
        if let Some(p) = param_after("pg_catalog.pg_constraint.contype =").filter(|p| !p.is_empty()) {
            w += &format!(" AND contype = {p}");
        }
        if let Some(a) = flat.find("pg_catalog.pg_constraint.conrelid IN (") {
            let rest = &flat[a + "pg_catalog.pg_constraint.conrelid IN (".len()..];
            if let Some(e) = rest.find(')') {
                w += &format!(" AND conrelid IN ({})", &rest[..e]);
            }
        }
        return format!(
            "SELECT conrelid, cols, conname, description, indnkeyatts, indnullsnotdistinct FROM pg_catalog.oliviadb_constraints WHERE {w} ORDER BY conrelid, conname"
        );
    }
    // SQLAlchemy 2 PostgreSQL reflection: non-primary indexes (`_index_query`). The projection
    // has only primary-key indexes (`NOT pg_index.indisprimary` matches no rows).
    if flat.contains("unnest(pg_catalog.pg_index.indkey)")
        && flat.contains("unnest(pg_catalog.pg_index.indclass)")
        && flat.contains("NOT pg_catalog.pg_index.indisprimary")
    {
        return "SELECT * FROM pg_catalog.oliviadb_non_pk_indexes".into();
    }
    if replaced { flat } else { q.to_string() }
}

/// Format text values as a PostgreSQL array literal (`{a,b}`; PostgreSQL 16 documentation, 8.15.2).
pub(crate) fn format_pg_text_array<'a>(elems: impl IntoIterator<Item = Option<&'a str>>) -> String {
    let mut out = String::from("{");
    for (k, e) in elems.into_iter().enumerate() {
        if k > 0 {
            out.push(',');
        }
        let Some(e) = e else {
            out.push_str("NULL");
            continue;
        };
        let needs_quote =
            e.is_empty() || e.eq_ignore_ascii_case("null") || e.bytes().any(|b| matches!(b, b',' | b'{' | b'}' | b'"' | b'\\' | b' ' | b'\t' | b'\n' | b'\r'));
        if needs_quote {
            out.push('"');
            for ch in e.chars() {
                if matches!(ch, '"' | '\\') {
                    out.push('\\');
                }
                out.push(ch);
            }
            out.push('"');
        } else {
            out.push_str(e);
        }
    }
    out.push('}');
    out
}

/// `format_type(oid, typmod)` for the types the projection uses.
pub fn format_type(oid: u32, typmod: i32) -> String {
    let ty = match oid {
        16 => SqlType::Bool,
        17 => SqlType::Bytea,
        20 => SqlType::Int8,
        21 => SqlType::Int2,
        23 => SqlType::Int4,
        25 => SqlType::Text,
        701 => SqlType::Float8,
        1082 => SqlType::Date,
        1184 => SqlType::Timestamptz,
        1043 => SqlType::Varchar(if typmod > 4 { typmod as usize - 4 } else { 0 }),
        1042 => SqlType::Bpchar(if typmod > 4 { typmod as usize - 4 } else { 0 }),
        1700 => {
            let m = if typmod >= 4 { typmod - 4 } else { 0 };
            SqlType::Numeric((m >> 16) as u32, (m & 0xFFFF) as u32)
        }
        _ => return "???".into(),
    };
    ty.display()
}

/// The object id of a base table's primary key constraint (its foreign key: one more).
pub fn pk_oid(table: u32) -> u32 {
    table + 200_000
}

/// `pg_get_indexdef(index oid)`.
pub fn indexdef(s: &Session, oid: u32) -> Option<String> {
    let x = s.tables.iter().find(|x| x.oid + 1 == oid && x.kind == TableKind::Base)?;
    Some(format!(
        "CREATE UNIQUE INDEX {}_pkey ON {} USING btree ({})",
        x.name,
        x.qualified(),
        x.pk.iter().map(|&c| x.columns[c].name.clone()).collect::<Vec<_>>().join(", ")
    ))
}

/// `pg_get_constraintdef(constraint oid)`.
pub fn constraintdef(s: &Session, oid: u32) -> Option<String> {
    let x = s.tables.iter().find(|x| x.kind == TableKind::Base && (pk_oid(x.oid) == oid || pk_oid(x.oid) + 1 == oid))?;
    let names = |v: &[usize]| v.iter().map(|&c| x.columns[c].name.clone()).collect::<Vec<_>>().join(", ");
    if pk_oid(x.oid) == oid {
        return Some(format!("PRIMARY KEY ({})", names(&x.pk)));
    }
    let fk = x.fk.as_ref()?;
    Some(format!("FOREIGN KEY ({}) REFERENCES {}.{}({})", names(&fk.cols), x.schema, fk.parent, fk.parent_cols.join(", ")))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The query psql 19 sends for `\d TABLE` to list the publications of a table, as
    /// `psql -E` echoes it (PostgreSQL's src/bin/psql/describe.c, describeOneTableDetails):
    /// a comment first, then the three-column UNION of PostgreSQL 15 on. OliviaDB has no
    /// publications, so it is answered with no rows and three columns.
    #[test]
    fn psql_19_describe_queries_start_with_a_comment() {
        let q = "/* Get publications that publish this table */\nSELECT pubname\n     , NULL\n     , NULL\nFROM pg_catalog.pg_publication p\n     JOIN pg_catalog.pg_publication_namespace pn ON p.oid = pn.pnpubid\n     JOIN pg_catalog.pg_class pc ON pc.relnamespace = pn.pnnspid\nWHERE pc.oid ='16384' and pg_catalog.pg_relation_is_publishable('16384')\nUNION\nSELECT pubname\n\t\t, NULL\n\t\t, NULL\nFROM pg_catalog.pg_publication p\nWHERE p.puballtables AND pg_catalog.pg_relation_is_publishable('16384')\nORDER BY 1;";
        assert_eq!(empty_catalog_query(q), Some(3));
        // Without the comment, as psql 15 to 18 send it.
        assert_eq!(empty_catalog_query(q.split_once('\n').unwrap().1), Some(3));
        // Line comments and nested block comments (PostgreSQL "Lexical Structure", 4.1.5).
        assert_eq!(skip_comments("-- a\n  /* b /* c */ d */ SELECT 1"), "SELECT 1");
        assert_eq!(skip_comments("/* open"), "");
        assert_eq!(empty_catalog_query("SELECT 1 /* pg_publication */"), None);
    }

    /// `format_type` of every type a column of the projection has, as PostgreSQL names them
    /// (PostgreSQL documentation, "Data Types", Table 8.1; the object ids of pg_type), which
    /// psql's `\d` shows in its Type column.
    #[test]
    fn format_type_names_every_column_type() {
        for (oid, name) in [
            (16, "boolean"),
            (17, "bytea"),
            (20, "bigint"),
            (21, "smallint"),
            (23, "integer"),
            (25, "text"),
            (701, "double precision"),
            (1082, "date"),
            (1184, "timestamp with time zone"),
        ] {
            assert_eq!(format_type(oid, -1), name, "oid {oid}");
        }
        assert_eq!(format_type(1043, 12), "character varying(8)");
        // PostgreSQL 16 format_type(1042, 18): character(14) (bpchar, documentation 8.3).
        assert_eq!(format_type(1042, 18), "character(14)");
        assert_eq!(format_type(1700, ((9 << 16) | 2) + 4), "numeric(9,2)");
    }
}

#[cfg(test)]
mod odbc_tests {
    use super::normalize;

    /// The statements psqlodbc 17 sends for SQLPrimaryKeys and SQLSpecialColumns(SQL_BEST_ROWID)
    /// (taken from its own communication log, CommLog=1, against a schema-described store) read the
    /// primary key through the index relation's attributes; they are answered from `key_column_usage`.
    #[test]
    fn psqlodbc_key_queries_read_the_key_constraint() {
        let pk = "select ta.attname, ia.attnum, ic.relname, n.nspname, tc.relname from pg_catalog.pg_attribute ta, pg_catalog.pg_attribute ia, pg_catalog.pg_class tc, pg_catalog.pg_index i, pg_catalog.pg_namespace n, pg_catalog.pg_class ic where tc.relname operator(pg_catalog.=) 'order' AND n.nspname operator(pg_catalog.=) 'customer' AND tc.oid operator(pg_catalog.=) i.indrelid AND i.indisprimary operator(pg_catalog.=) 't' AND ta.attnum operator(pg_catalog.=) i.indkey[ia.attnum-1] order by ia.attnum";
        let n = normalize(pk);
        assert!(n.contains("information_schema.key_column_usage") && n.contains("table_name = 'order'") && n.contains("table_schema = 'customer'"), "{n}");
        let sp = "select NULL as \"SCOPE\",a.attname AS \"COLUMN_NAME\",t.typname AS \"DATA_TYPE\" FROM pg_class c LEFT JOIN pg_index i ON i.indrelid = c.oid AND a.attnum = ANY (i.indkey[0:(i.indnkeyatts - 1)]) WHERE i.indisprimary and a.attnum > 0 and c.relname='customer' and n.nspname = 'customer'";
        let n = normalize(sp);
        assert!(n.contains("c.relname = 'customer'") && n.contains("n.nspname = 'customer'") && !n.contains("indkey"), "{n}");
    }

    /// pgJDBC 42.7.11's `getPrimaryKeys` and its `TypeInfoCache` name lookup (the texts are the
    /// driver's own, read from the constants of its `PgDatabaseMetaData` and `TypeInfoCache` classes
    /// with the parameters as `$n`): neither is valid in the projection's SQL, both are answered from
    /// its catalogs with the driver's parameters.
    #[test]
    fn pgjdbc_42_7_11_primary_keys_and_type_lookup() {
        let pk = "SELECT        result.TABLE_CAT AS \"TABLE_CAT\",        result.TABLE_SCHEM AS \"TABLE_SCHEM\",        result.TABLE_NAME AS \"TABLE_NAME\",        result.COLUMN_NAME AS \"COLUMN_NAME\",        result.KEY_SEQ AS \"KEY_SEQ\",        result.PK_NAME AS \"PK_NAME\"FROM      (SELECT current_database() AS TABLE_CAT, n.nspname AS TABLE_SCHEM,   ct.relname AS TABLE_NAME, a.attname AS COLUMN_NAME,   (information_schema._pg_expandarray(i.indkey)).n AS KEY_SEQ, ci.relname AS PK_NAME,   information_schema._pg_expandarray(i.indkey) AS KEYS, a.attnum AS A_ATTNUM, i.indnkeyatts as KEY_COUNT FROM pg_catalog.pg_class ct   JOIN pg_catalog.pg_attribute a ON (ct.oid = a.attrelid)   JOIN pg_catalog.pg_namespace n ON (ct.relnamespace = n.oid)   JOIN pg_catalog.pg_index i ON ( a.attrelid = i.indrelid)   JOIN pg_catalog.pg_class ci ON (ci.oid = i.indexrelid) WHERE true AND n.nspname = $1 AND ct.relname = $2 AND i.indisprimary ) result where  result.A_ATTNUM = (result.KEYS).x AND result.KEY_SEQ <= KEY_COUNT ORDER BY result.table_name, result.pk_name, result.key_seq";
        let n = normalize(pk);
        assert!(
            !n.contains("_pg_expandarray")
                && n.contains("information_schema.key_column_usage")
                && n.contains("table_schema = $1")
                && n.contains("table_name = $2"),
            "{n}"
        );
        let ty = "SELECT pg_type.oid, typname   FROM pg_catalog.pg_type   LEFT   JOIN (select ns.oid as nspoid, ns.nspname, r.r           from pg_namespace as ns           join ( select s.r, (current_schemas(false))[s.r] as nspname                    from generate_series(1, array_upper(current_schemas(false), 1)) as s(r) ) as r          using ( nspname )        ) as sp     ON sp.nspoid = typnamespace  WHERE typname = $1  ORDER BY sp.r, pg_type.oid DESC LIMIT 1;";
        let n = normalize(ty);
        assert_eq!(n, "SELECT pg_type.oid, typname FROM pg_catalog.pg_type WHERE typname = $1 ORDER BY pg_type.oid DESC LIMIT 1");
        // 42.7.14 reads the key through the constraint's `conkey` and compares with the plain `=`.
        let pk14 = "SELECT result.TABLE_CAT AS \"TABLE_CAT\", result.PK_NAME AS \"PK_NAME\" FROM (SELECT current_database() AS TABLE_CAT, n.nspname AS TABLE_SCHEM,   ct.relname AS TABLE_NAME, a.attname AS COLUMN_NAME,   (information_schema._pg_expandarray(con.conkey)).n AS KEY_SEQ, con.conname AS PK_NAME,   information_schema._pg_expandarray(con.conkey) AS KEYS, a.attnum AS A_ATTNUM FROM pg_catalog.pg_constraint con   JOIN pg_catalog.pg_class ct ON (con.conrelid = ct.oid)   JOIN pg_catalog.pg_namespace n ON (ct.relnamespace = n.oid)   JOIN pg_catalog.pg_attribute a ON (a.attrelid = ct.oid) WHERE con.contype = 'p'  AND n.nspname = $1 AND ct.relname = $2 ) result where  result.A_ATTNUM = (result.KEYS).x ORDER BY result.table_name, result.pk_name, result.key_seq";
        let n = normalize(pk14);
        assert!(!n.contains("_pg_expandarray") && n.contains("table_schema = $1") && n.contains("table_name = $2"), "{n}");
    }

    /// psqlodbc's SQLForeignKeys statement (communication log, `CommLog=1`) names `conkey`
    /// subscripts and `generate_series`; it is answered from the foreign key view with the driver's
    /// table filter on the side the statement names.
    #[test]
    fn psqlodbc_foreign_keys_query_reads_the_key_view() {
        let q = |side: &str| {
            format!(
                "select 'oliviadb'::name as \"PKTABLE_CAT\" from ((select cn.oid, conrelid, conkey, confrelid, confkey, generate_series(array_lower(conkey, 1), array_upper(conkey, 1)) as i, confupdtype from pg_catalog.pg_constraint cn, pg_catalog.pg_class c, pg_catalog.pg_namespace n where contype operator(pg_catalog.=) 'f' and {side} = c.oid and relname operator(pg_catalog.=) 'order' and n.oid operator(pg_catalog.=) c.relnamespace and n.nspname operator(pg_catalog.=) 'customer') ref"
            )
        };
        let n = normalize(&q("confrelid"));
        assert!(n.contains("oliviadb_foreign_keys") && n.contains("\"PKTABLE_NAME\" = 'order'") && n.contains("\"PKTABLE_SCHEM\" = 'customer'"), "{n}");
        let n = normalize(&q("conrelid"));
        assert!(n.contains("\"FKTABLE_NAME\" = 'order'") && !n.contains("PKTABLE_NAME"), "{n}");
        assert_eq!(crate::value::SqlType::Int2Vector.oid(), 22);
        assert_eq!(crate::value::SqlType::TextArray.oid(), 1009);
        assert_eq!(super::format_pg_text_array([Some("customer_id"), Some("number")]), "{customer_id,number}");
        assert_eq!(super::format_pg_text_array([Some("a,b"), Some("c\"d"), Some("")]), r#"{"a,b","c\"d",""}"#);
    }
}
