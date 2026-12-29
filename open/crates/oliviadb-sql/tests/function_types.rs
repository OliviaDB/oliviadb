// SPDX-License-Identifier: Apache-2.0
//! Every function and operator of the projection on a column of each type. The expected values are
//! the answers of a PostgreSQL 16.16 server to `SELECT <expression> FROM t`, one row, with
//! `t (c char(8), v varchar(8), n numeric(7,2), d date, b bytea)` holding `'ab'`, `'ab'`, `12.50`,
//! `'2026-01-31'`, `'\\x6162'` and `TimeZone` UTC; `!` is the SQLSTATE of its error.

use oliviadb_sql::data::Data;
use oliviadb_sql::exec::{Limits, Session};
use oliviadb_sql::model::{ColSrc, Column, Table, TableKind};
use oliviadb_sql::scan::{Budget, Fixed};
use oliviadb_sql::sql::AsOf;
use oliviadb_sql::value::{Dec, SqlType, Val};

const COLUMNS: [&str; 5] = ["c", "v", "n", "d", "b"];

#[rustfmt::skip]
const POSTGRESQL: &[(&str, [&str; 5])] = &[
    ("upper({x})", ["AB", "AB", "!42883", "!42883", "!42883"]),
    ("lower({x})", ["ab", "ab", "!42883", "!42883", "!42883"]),
    ("trim({x})", ["ab", "ab", "!42883", "!42883", "!42883"]),
    ("btrim({x})", ["ab", "ab", "!42883", "!42883", "!42883"]),
    ("rtrim({x})", ["ab", "ab", "!42883", "!42883", "!42883"]),
    ("ltrim({x})", ["ab", "ab", "!42883", "!42883", "!42883"]),
    ("substr({x}, 2)", ["b", "b", "!42883", "!42883", "\\x62"]),
    ("substr({x}, 2, 2)", ["b", "b", "!42883", "!42883", "\\x62"]),
    ("substring({x}, 2, 2)", ["b", "b", "!42883", "!42883", "\\x62"]),
    ("length({x})", ["2", "2", "!42883", "!42883", "2"]),
    ("char_length({x})", ["2", "2", "!42883", "!42883", "!42883"]),
    ("character_length({x})", ["2", "2", "!42883", "!42883", "!42883"]),
    ("octet_length({x})", ["8", "2", "!42883", "!42883", "2"]),
    ("replace({x}, 'a', 'z')", ["zb", "zb", "!42883", "!42883", "!42883"]),
    ("replace('abc', {x}, 'z')", ["zc", "zc", "!42883", "!42883", "!42883"]),
    ("replace('abc', 'a', {x})", ["abbc", "abbc", "!42883", "!42883", "!42883"]),
    ("concat({x}, '|')", ["ab      |", "ab|", "12.50|", "2026-01-31|", "\\x6162|"]),
    ("coalesce({x}, {x})", ["ab      ", "ab", "12.50", "2026-01-31", "\\x6162"]),
    ("nullif({x}, {x})", ["<null>", "<null>", "<null>", "<null>", "<null>"]),
    ("abs({x})", ["!42883", "!42883", "12.50", "!42883", "!42883"]),
    ("round({x})", ["!42883", "!42883", "13", "!42883", "!42883"]),
    ("round({x}, 1)", ["!42883", "!42883", "12.5", "!42883", "!42883"]),
    ("{x} || '|'", ["ab|", "ab|", "12.50|", "2026-01-31|", "\\x61627c"]),
    ("'|' || {x}", ["|ab", "|ab", "|12.50", "|2026-01-31", "\\x7c6162"]),
    ("{x} || {x}", ["abab", "abab", "!42883", "!42883", "\\x61626162"]),
    ("{x} LIKE 'a%'", ["t", "t", "!42883", "!42883", "t"]),
    ("{x} ~ 'a'", ["t", "t", "!42883", "!42883", "!42883"]),
    ("{x} ILIKE 'A%'", ["t", "t", "!42883", "!42883", "!42883"]),
    ("{x} + 1", ["!42883", "!42883", "13.50", "2026-02-01", "!42883"]),
    ("{x} - 1", ["!42883", "!42883", "11.50", "2026-01-30", "!42883"]),
    ("{x} * 2", ["!42883", "!42883", "25.00", "!42883", "!42883"]),
    ("{x} / 2", ["!42883", "!42883", "6.2500000000000000", "!42883", "!42883"]),
    ("{x} % 2", ["!42883", "!42883", "0.50", "!42883", "!42883"]),
    ("- {x}", ["!42883", "!42883", "-12.50", "!42883", "!42883"]),
    ("min({x})", ["ab      ", "ab", "12.50", "2026-01-31", "!42883"]),
    ("max({x})", ["ab      ", "ab", "12.50", "2026-01-31", "!42883"]),
    ("sum({x})", ["!42883", "!42883", "12.50", "!42883", "!42883"]),
    ("avg({x})", ["!42883", "!42883", "12.5000000000000000", "!42883", "!42883"]),
    ("count({x})", ["1", "1", "1", "1", "1"]),
    ("string_agg({x}, ',')", ["ab", "ab", "!42883", "!42883", "\\x6162"]),
    ("bool_and({x})", ["!42883", "!42883", "!42883", "!42883", "!42883"]),
    ("bool_or({x})", ["!42883", "!42883", "!42883", "!42883", "!42883"]),
    ("every({x})", ["!42883", "!42883", "!42883", "!42883", "!42883"]),
    ("date_trunc('month', {x})", ["!42883", "!42883", "!42883", "2026-01-01 00:00:00+00", "!42883"]),
    ("extract(year FROM {x})", ["!42883", "!42883", "!42883", "2026", "!42883"]),
    ("date_part('year', {x})", ["!42883", "!42883", "!42883", "2026", "!42883"]),
    ("array_to_string({x}, ',')", ["!42883", "!42883", "!42883", "!42883", "!42883"]),
    ("array_length({x}, 1)", ["!42883", "!42883", "!42883", "!42883", "!42883"]),
    ("to_regtype({x})", ["<null>", "<null>", "!42883", "!42883", "!42883"]),
    ("current_setting({x})", ["!42704", "!42704", "!42883", "!42883", "!42883"]),
];

struct OneRow;

impl Data for OneRow {
    fn now_version(&self) -> u64 {
        1
    }
    fn version_of(&self, _: &AsOf, _: Option<&str>) -> Result<u64, String> {
        Ok(1)
    }
    fn row_rule(&self, _: &Table) -> bool {
        false
    }
    fn rows(&self, _: &Table, _: u64, _: &[Fixed], _: &Budget, f: &mut dyn FnMut(&[Val]) -> Result<bool, String>) -> Result<(), String> {
        let row = [
            Val::Char("ab      ".into(), false),
            Val::Text("ab".into()),
            Val::Num(Dec { m: 1250, s: 2 }),
            Val::Text("2026-01-31".into()),
            Val::Bytes(b"ab".to_vec()),
        ];
        f(&row).map(drop)
    }
}

fn session() -> Session {
    let types = [SqlType::Bpchar(8), SqlType::Varchar(8), SqlType::Numeric(7, 2), SqlType::Date, SqlType::Bytea];
    let columns = COLUMNS
        .iter()
        .zip(types)
        .map(|(n, ty)| Column {
            name: (*n).into(),
            ty,
            src: ColSrc::Field((*n).into()),
            attr: None,
            mask: None,
            pdata: false,
            not_null: false,
            enum_members: vec![],
        })
        .collect();
    let t = Table {
        oid: 16_384,
        schema: "public".into(),
        name: "t".into(),
        dbd: "T".into(),
        seg: 0,
        segname: "T".into(),
        path: vec![0],
        kind: TableKind::Base,
        variant: None,
        view_of: None,
        columns,
        pk: vec![],
        fk: None,
        unique: vec![false],
        keyed: vec![false],
        key_parts: vec![0],
        variants: vec![],
        key_aliases: vec![],
    };
    Session::with_data(vec![t], Box::new(OneRow), Limits::default())
}

fn answer(s: &mut Session, sql: &str) -> String {
    match s.query(sql) {
        Ok(rs) => oliviadb_sql::server::text_rows(&rs)[0][0].clone().unwrap_or_else(|| "<null>".into()),
        Err(e) => format!("!{}", &e[..e.find(':').unwrap_or(e.len())]),
    }
}

#[test]
fn every_function_and_operator_on_every_column_type() {
    let mut s = session();
    let mut wrong = vec![];
    for (expr, answers) in POSTGRESQL {
        for (col, want) in COLUMNS.iter().zip(answers) {
            let sql = format!("SELECT {} FROM t", expr.replace("{x}", col));
            let got = answer(&mut s, &sql);
            if got != *want {
                wrong.push(format!("{sql}: {got:?}, PostgreSQL {want:?}"));
            }
        }
    }
    assert!(wrong.is_empty(), "{} of {} differ:\n{}", wrong.len(), POSTGRESQL.len() * 5, wrong.join("\n"));
}

/// Arrays written as text, casts to a length, `LIKE` and `~` on character(n), and the scale of
/// numeric results (OliviaDB/oliviadb#1057, #1058, #1060). Each value is the answer of a
/// PostgreSQL 17.12 server with the table of this file; rows are joined by `;`, columns by `|`.
#[rustfmt::skip]
const VALUES: &[(&str, &str)] = &[
    (r#"select array_to_string(array['a','b c','',null,'d"e','{x}','NULL'],';')"#, r#"a;b c;;d"e;{x};NULL"#),
    (r#"select array_to_string(array['a',null],',','*')"#, r#"a,*"#),
    (r#"select array_to_string(array['x y'],', ')"#, r#"x y"#),
    (r#"select array_to_string(array[null,null]::text[],',')"#, r#""#),
    (r#"select array_to_string(array['a','b'],null)"#, r#"<null>"#),
    (r#"select array_to_string(array['a',null],',',null)"#, r#"a"#),
    (r#"select array_to_string(array[1,null,3],'-','?')"#, r#"1-?-3"#),
    (r#"select array_to_string(array['  ab'::char(6),'  ab'::char(6)],',')"#, r#"  ab  ,  ab  "#),
    (r#"select array_to_string(array[''::char(6),'a'::char(6)],',')"#, r#"      ,a     "#),
    (r#"select array_to_string(array[c, v], ',') from t"#, r#"ab      ,ab"#),
    (r#"select array['a','b c','',null,'d"e','{x}','NULL','a\b','a,b']"#, r#"{a,"b c","",NULL,"d\"e","{x}","NULL","a\\b","a,b"}"#),
    (r#"select array_length(array['a',null],1)"#, r#"2"#),
    (r#"select (array['a',null,'c'])[2]"#, r#"<null>"#),
    (r#"select (array['a',null,'c'])[3]"#, r#"c"#),
    (r#"select (array['a b','"q"'])[2]"#, r#""q""#),
    (r#"select (array[c])[1] || '|' from t"#, r#"ab|"#),
    (r#"select 'a' = any(array['a',null])"#, r#"t"#),
    (r#"select 'z' = any(array['a',null])"#, r#"<null>"#),
    (r#"select 'z' = any(array['a','b'])"#, r#"f"#),
    (r#"select 'z' <> all(array['a',null])"#, r#"<null>"#),
    (r#"select 'a' = any(array['NULL'])"#, r#"f"#),
    (r#"select c = any(array['ab','x']) from t"#, r#"t"#),
    (r#"select 'ab' = any(array[c]) from t"#, r#"t"#),
    (r#"select array(select x from (values ('a b'),(null),(''),('NULL'),('q"r')) t(x))"#, r#"{"a b",NULL,"","NULL","q\"r"}"#),
    (r#"select array_to_string(array(select x from (values ('a b'),(null),('')) t(x)),';','-')"#, r#"a b;-;"#),
    (r#"select 'abcdefgh'::char(3)"#, r#"abc"#),
    (r#"select cast('abcdefgh' as character(3)) || '|'"#, r#"abc|"#),
    (r#"select 'ab'::char(5) = 'ab '::char(5)"#, r#"t"#),
    (r#"select 'ab'::char(5) = 'ab'"#, r#"t"#),
    (r#"select octet_length('ab'::char(5))"#, r#"5"#),
    (r#"select 'ab'::char(5) || '|'"#, r#"ab|"#),
    (r#"select 'abc'::char || '|'"#, r#"a|"#),
    (r#"select 'abc'::character || '|'"#, r#"a|"#),
    (r#"select 'ab  '::bpchar || '|'"#, r#"ab|"#),
    (r#"select octet_length('ab  '::bpchar)"#, r#"4"#),
    (r#"select 'abcdef'::varchar(3) || '|'"#, r#"abc|"#),
    (r#"select 'ab   '::varchar(3) || '|'"#, r#"ab |"#),
    (r#"select cast('abcdef' as character varying(2))"#, r#"ab"#),
    (r#"select 12345::char(3)"#, r#"123"#),
    (r#"select 'ab'::char(4)::text || '|'"#, r#"ab|"#),
    (r#"select 'ab'::char(4)::varchar(8) || '|'"#, r#"ab|"#),
    (r#"select 'ab'::char(4)::char(2) || '|'"#, r#"ab|"#),
    (r#"select concat('ab'::char(5),'|')"#, r#"ab   |"#),
    (r#"select length('ab'::char(5))"#, r#"2"#),
    (r#"select 'POS'::char(6) like 'POS'"#, r#"f"#),
    (r#"select 'POS'::char(6) like 'POS%'"#, r#"t"#),
    (r#"select 'POS'::char(6) like 'POS___'"#, r#"t"#),
    (r#"select 'POS'::char(6) ~ 'S$'"#, r#"f"#),
    (r#"select 'POS'::char(6) ~ 'S +$'"#, r#"t"#),
    (r#"select 'POS'::char(6) ilike 'pos'"#, r#"f"#),
    (r#"select 'POS'::char(6) not like 'POS'"#, r#"t"#),
    (r#"select 'POS'::char(6) !~ 'S$'"#, r#"t"#),
    (r#"select c like 'ab' from t"#, r#"f"#),
    (r#"select c ~ 'b$' from t"#, r#"f"#),
    (r#"select octet_length(c) from t"#, r#"8"#),
    (r#"select concat(c, '|') from t"#, r#"ab      |"#),
    (r#"select c = v from t"#, r#"t"#),
    (r#"select c = 'ab   '::text from t"#, r#"f"#),
    (r#"select c = 'ab   '::varchar from t"#, r#"t"#),
    (r#"select 'ab'::char(3) = 'ab'::char(8)"#, r#"t"#),
    (r#"select 'ab'::char(3) in ('ab ', 'x')"#, r#"t"#),
    (r#"select count(*) from (select distinct x::char(4) from (values ('ab'),('ab  '),('abcdef'),('abcdxx')) t(x)) q"#, r#"2"#),
    (r#"select x::char(2), count(*) from (values ('abc'),('abd'),('x')) t(x) group by 1 order by 1"#, r#"ab|2;x |1"#),
    (r#"select min(x::char(4)) || '|', max(x::char(4)) || '|' from (values ('b'),('a')) t(x)"#, r#"a||b|"#),
    (r#"select min(x::char(4)), max(x::char(4)) from (values ('b'),('a')) t(x)"#, r#"a   |b   "#),
    (r#"select string_agg(x::char(4), ',') from (values ('b'),('a')) t(x)"#, r#"b,a"#),
    (r#"select count(*) from (values ('ab')) a(x) join (values ('ab  ')) b(y) on a.x::char(3) = b.y::char(5)"#, r#"1"#),
    (r#"select x::char(3) || '|' from (values ('b'),('a '),('a!')) t(x) order by x::char(3)"#, r#"a|;a!|;b|"#),
    (r#"select '1.005'::numeric(5,2)"#, r#"1.01"#),
    (r#"select 12::numeric(3,1)"#, r#"12.0"#),
    (r#"select 123::numeric(3,1)"#, r#"!22003"#),
    (r#"select n::numeric(5,1) from t"#, r#"12.5"#),
    (r#"select 1::numeric/3"#, r#"0.33333333333333333333"#),
    (r#"select 1.0/7"#, r#"0.14285714285714285714"#),
    (r#"select 100000000.00/3"#, r#"33333333.333333333333"#),
    (r#"select 2871439000.00/3"#, r#"957146333.33333333"#),
    (r#"select 10::numeric/2"#, r#"5.0000000000000000"#),
    (r#"select 22::numeric/7"#, r#"3.1428571428571429"#),
    (r#"select 1000000::numeric/3"#, r#"333333.333333333333"#),
    (r#"select 0.001/7"#, r#"0.00014285714285714286"#),
    (r#"select 7/0.001"#, r#"7000.0000000000000000"#),
    (r#"select 1::numeric/1000000000"#, r#"0.0000000010000000000000000000"#),
    (r#"select 1000000000000::numeric/7"#, r#"142857142857.14285714"#),
    (r#"select 9999::numeric/10000"#, r#"0.99990000000000000000"#),
    (r#"select 10000::numeric/9999"#, r#"1.0001000100010001"#),
    (r#"select 5::numeric/5"#, r#"1.00000000000000000000"#),
    (r#"select 0::numeric/3"#, r#"0.00000000000000000000"#),
    (r#"select -1::numeric/3"#, r#"-0.33333333333333333333"#),
    (r#"select -7.5/-0.25"#, r#"30.0000000000000000"#),
    (r#"select 12.50/2"#, r#"6.2500000000000000"#),
    (r#"select 123456789.123456789/0.000000001"#, r#"123456789123456789.000000000"#),
    (r#"select 0.00000001/3"#, r#"0.0000000033333333333333333333"#),
    (r#"select 99999999999999999999::numeric/3"#, r#"33333333333333333333"#),
    (r#"select 1.00000000000000000000/3"#, r#"0.33333333333333333333"#),
    (r#"select 9999::numeric/4"#, r#"2499.7500000000000000"#),
    (r#"select 1234.5678/8765.4321"#, r#"0.14084505885340210439"#),
    (r#"select n/3 from t"#, r#"4.1666666666666667"#),
    (r#"select n % 7, n * 1.5, n * n from t"#, r#"5.50|18.750|156.2500"#),
    (r#"select round(1234.5678, -2)"#, r#"1200"#),
    (r#"select round(2.5), round(-2.5), round(1.005, 2)"#, r#"3|-3|1.01"#),
    (r#"select sum(x), avg(x) from (values (1.00),(2.00),(2.00)) t(x)"#, r#"5.00|1.6666666666666667"#),
    (r#"select avg(x) from (values (1),(2),(2)) t(x)"#, r#"1.6666666666666667"#),
    (r#"select avg(x) from (values (100000000::numeric),(100000000),(100000001)) t(x)"#, r#"100000000.333333333333"#),
    (r#"select avg(x) from (values (0.0001),(0.0002),(0.0002)) t(x)"#, r#"0.00016666666666666667"#),
    (r#"select avg(x) from (values (123456::bigint),(1)) t(x)"#, r#"61728.500000000000"#),
    (r#"select sum(x)/count(*) from (values (1.00),(2.00),(2.00)) t(x)"#, r#"1.6666666666666667"#),
];

/// The rows of a statement sent as a simple query, or as Parse, Bind and Execute.
fn table(s: &mut Session, sql: &str, extended: bool) -> String {
    let rs = if extended {
        s.parse(sql).and_then(|st| {
            let mut types = vec![];
            s.infer_param_types(&st, &mut types);
            let st = s.bind_param_types(st, &types);
            match s.run(&st, &[])? {
                oliviadb_sql::exec::Outcome::Rows(rs) => Ok(rs),
                _ => Err("XX000:no rows".into()),
            }
        })
    } else {
        s.query(sql)
    };
    match rs {
        Ok(rs) => {
            let row = |r: &Vec<Option<String>>| r.iter().map(|v| v.clone().unwrap_or_else(|| "<null>".into())).collect::<Vec<_>>().join("|");
            oliviadb_sql::server::text_rows(&rs).iter().map(row).collect::<Vec<_>>().join(";")
        }
        Err(e) => format!("!{}", &e[..e.find(':').unwrap_or(e.len())]),
    }
}

#[test]
fn arrays_lengths_patterns_and_scales() {
    let mut s = session();
    let mut wrong = vec![];
    for (sql, want) in VALUES {
        for extended in [false, true] {
            let got = table(&mut s, sql, extended);
            if got != *want {
                wrong.push(format!("{sql} (extended: {extended}): {got:?}, PostgreSQL {want:?}"));
            }
        }
    }
    assert!(wrong.is_empty(), "{} differ:\n{}", wrong.len(), wrong.join("\n"));
}
