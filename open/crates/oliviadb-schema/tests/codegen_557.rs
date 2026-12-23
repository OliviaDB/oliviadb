// SPDX-License-Identifier: Apache-2.0
//! OliviaDB/oliviadb#557: the generated `node()` of every language compares the model's own key with
//! the path the model holds. The behaviour against a server is tested in each client library.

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
fn every_language_compares_the_key() {
    for (lang, check) in [
        (Lang::Rust, "let key = [enc(&key_part(&self.code))].join(\",\");"),
        (Lang::Java, "path.requireKey(code);"),
        (Lang::Python, "want = _d.Path.root(\"_\").key(self.code).text"),
        (Lang::Ts, "const want = [enc(keyText(m.code))].join(\",\");"),
    ] {
        let code = text(lang);
        assert!(code.contains(check), "{lang:?}: {code}");
    }
}
