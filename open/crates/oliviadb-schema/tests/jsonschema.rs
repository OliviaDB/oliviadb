// SPDX-License-Identifier: AGPL-3.0-only OR LicenseRef-OliviaDB-Commercial
//! The canonical JSON agrees with the JSON Schema in spec/schema/. A small validator of
//! the keywords that schema uses (type, required, properties, additionalProperties,
//! items, minItems, minimum, maximum, minLength, enum, const, oneOf, $ref); `pattern` is
//! not evaluated here (no regular expressions without a dependency).

use oliviadb_core::json::Json;

struct Validator {
    root: Json,
}

impl Validator {
    fn resolve<'a>(&'a self, s: &'a Json) -> &'a Json {
        match s.get("$ref").and_then(|r| r.as_str()) {
            Some(r) => {
                let name = r.strip_prefix("#/$defs/").expect("local refs only");
                self.resolve(self.root.get("$defs").and_then(|d| d.get(name)).expect("defined"))
            }
            None => s,
        }
    }

    fn check(&self, s: &Json, v: &Json, at: &str, errs: &mut Vec<String>) {
        let s = self.resolve(s);
        if let Some(alts) = s.get("oneOf").and_then(|x| x.as_arr()) {
            let ok = alts
                .iter()
                .filter(|a| {
                    let mut e = vec![];
                    self.check(a, v, at, &mut e);
                    e.is_empty()
                })
                .count();
            if ok != 1 {
                errs.push(format!("{at}: matches {ok} of the oneOf alternatives"));
            }
            return;
        }
        if let Some(t) = s.get("type") {
            let types: Vec<&str> = match t {
                Json::Str(x) => vec![x.as_str()],
                Json::Arr(a) => a.iter().filter_map(|x| x.as_str()).collect(),
                _ => vec![],
            };
            let is = match v {
                Json::Obj(_) => "object",
                Json::Arr(_) => "array",
                Json::Str(_) => "string",
                Json::Int(_) => "integer",
                Json::Bool(_) => "boolean",
                Json::Null => "null",
                Json::Num(_) => "number",
            };
            if !types.contains(&is) {
                errs.push(format!("{at}: {is}, not {types:?}"));
                return;
            }
        }
        if let Some(e) = s.get("enum").and_then(|x| x.as_arr())
            && !e.contains(v)
        {
            errs.push(format!("{at}: {} not in the enum", v.canonical()));
        }
        if let Some(c) = s.get("const")
            && c != v
        {
            errs.push(format!("{at}: not {}", c.canonical()));
        }
        if let (Some(m), Json::Int(i)) = (s.get("minimum").and_then(|x| x.as_int()), v)
            && *i < m
        {
            errs.push(format!("{at}: below {m}"));
        }
        if let (Some(m), Json::Int(i)) = (s.get("maximum").and_then(|x| x.as_int()), v)
            && *i > m
        {
            errs.push(format!("{at}: above {m}"));
        }
        if let (Some(m), Json::Str(x)) = (s.get("minLength").and_then(|x| x.as_int()), v)
            && (x.chars().count() as i64) < m
        {
            errs.push(format!("{at}: shorter than {m}"));
        }
        if let Json::Arr(a) = v {
            if let Some(m) = s.get("minItems").and_then(|x| x.as_int())
                && (a.len() as i64) < m
            {
                errs.push(format!("{at}: fewer than {m} items"));
            }
            if let Some(it) = s.get("items") {
                for (i, x) in a.iter().enumerate() {
                    self.check(it, x, &format!("{at}[{i}]"), errs);
                }
            }
        }
        if let Json::Obj(o) = v {
            for r in s.get("required").and_then(|x| x.as_arr()).unwrap_or(&[]) {
                let k = r.as_str().unwrap();
                if !o.contains_key(k) {
                    errs.push(format!("{at}: {k} required"));
                }
            }
            let props = s.get("properties");
            for (k, x) in o {
                match props.and_then(|p| p.get(k)) {
                    Some(ps) => self.check(ps, x, &format!("{at}.{k}"), errs),
                    None if s.get("additionalProperties") == Some(&Json::Bool(false)) => errs.push(format!("{at}: {k} not allowed")),
                    None => {}
                }
            }
        }
    }

    fn errors(&self, v: &Json) -> Vec<String> {
        let mut e = vec![];
        self.check(&self.root, v, "$", &mut e);
        e
    }
}

fn validator() -> Validator {
    let t = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/../../../spec/schema/oliviadb-schema.schema.json")).unwrap();
    Validator { root: Json::parse(&t).unwrap() }
}

#[test]
fn canonical_json_follows_the_json_schema() {
    let v = validator();
    let bank = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/../../../spec/schema/examples/bank.olv")).unwrap();
    let sc = oliviadb_schema::load(&bank).unwrap();
    let j = oliviadb_schema::canon::to_json(&sc);
    assert_eq!(v.errors(&j), Vec::<String>::new());
}

#[test]
fn the_json_schema_refuses_what_the_reader_refuses() {
    let v = validator();
    let bad = [
        r#"{"name":"s"}"#,
        r#"{"name":"s","version":1,"colour":1}"#,
        r#"{"name":"s","version":1,"aggregates":[{"name":"A","root":{"name":"A","key_format":3,"twins":"unique"}}]}"#,
        r#"{"name":"s","version":1,"aggregates":[{"name":"A","root":{"name":"A","key_format":2,"twins":"some"}}]}"#,
        r#"{"name":"s","version":1,"profiles":[{"name":"p","principal":{"kind":"robot","id":"x"},"mode":"enforce","consistency":{"level":"strong"},"txn_scope":"aggregate"}]}"#,
        r#"{"name":"s","version":1,"profiles":[{"name":"p","principal":{"kind":"agent","id":"x"},"mode":"enforce","consistency":{"level":"strong"},"txn_scope":"aggregate","grants":[{"verb":"read","path":"A"}]}]}"#,
    ];
    for b in bad {
        let j = Json::parse(b).unwrap();
        assert!(!v.errors(&j).is_empty(), "the JSON Schema accepts {b}");
        assert!(oliviadb_schema::canon::from_json(&j).is_err(), "the reader accepts {b}");
    }
}
