// SPDX-License-Identifier: Apache-2.0
//! OliviaDB/oliviadb#557: the generated `node()` of every language compares the model's path with the one
//! the model itself was read with, and names the typed key or the parent's handle to use instead. The
//! behaviour against a server is tested in each client library.

use oliviadb_schema::codegen::Lang;
use oliviadb_schema::codegen::dsl::{DslOptions, generate};

const ORG: &str = r#"
schema org version 1
aggregate Org {
  key id: string(16)
  1 name: string(40)
  child Dept [code: string(8)] unique { 1 title: string(80) }
}
profile sdk for service "sdk-agent" {
  get    Org/{id}/**
  update Org/{id}/Dept/{d}
}
"#;

fn text(lang: Lang) -> String {
    let schema = oliviadb_schema::load(ORG).unwrap();
    let opts = DslOptions { profile: Some("sdk".into()), ..Default::default() };
    generate(&schema, lang, &opts).unwrap().into_iter().map(|f| f.1).collect()
}

#[test]
fn python_keeps_the_origin_in_an_init_only_variable() {
    let py = text(Lang::Python);
    assert!(py.contains("    _origin: InitVar[str | None] = None\n"), "{py}");
    assert!(py.contains(r#"_d.require_server_path(self.path, "Dept", getattr(self, "_origin"), "Org.key(..).dept(..)")"#), "{py}");
}

#[test]
fn java_checks_the_model_the_path_was_read_with() {
    let java = text(Lang::Java);
    assert!(java.contains(r#"path.requireReadAs(this, "Dept", "Org.key(..).dept(..)");"#), "{java}");
}

#[test]
fn rust_keeps_the_origin_in_a_field_debug_leaves_out() {
    let rs = text(Lang::Rust);
    assert!(rs.contains("    pub sdk_origin: oliviadb::dsl::Origin,\n"), "{rs}");
    assert!(rs.contains(r#"DeptPath(self.sdk_origin.path(p, Some(&[enc(&key_part(&self.code))].join(",")), "Dept", "Org::key(..).dept(..)"))"#), "{rs}");
    assert!(rs.contains("pub fn try_node(&self) -> Result<DeptPath>"), "{rs}");
    assert!(rs.contains(r#"f.debug_struct("Dept").field("code", &self.code).field("path", &self.path).field("title", &self.title).finish()"#), "{rs}");
}
