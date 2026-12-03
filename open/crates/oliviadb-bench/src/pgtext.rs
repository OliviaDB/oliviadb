// SPDX-License-Identifier: AGPL-3.0-only OR LicenseRef-OliviaDB-Commercial
//! The PostgreSQL client's rows as text, with the work the native client does for its nodes
//! (native.rs, `Conn::node`): every column of every row is read with `Row::get` and turned
//! into a `String` (character columns without trailing pad blanks, numbers in decimal), and
//! each row becomes one [`Node`] holding the column names and values, as each native node does
//! with its field names and values. Decimals and timestamps arrive as text already: the
//! statements cast them (`::text`) on the server, as PostgreSQL's own clients receive them.

use crate::native::Node;
use tokio_postgres::Row;
use tokio_postgres::types::{FromSql, Type};

/// One column's value as text (`None` for NULL).
struct Text(Option<String>);

impl<'a> FromSql<'a> for Text {
    fn from_sql(ty: &Type, raw: &'a [u8]) -> Result<Self, Box<dyn std::error::Error + Sync + Send>> {
        let s = match *ty {
            Type::BPCHAR => std::str::from_utf8(raw)?.trim_end_matches(' ').to_string(),
            Type::TEXT | Type::VARCHAR | Type::NAME => std::str::from_utf8(raw)?.to_string(),
            Type::CHAR => (raw[0] as char).to_string(),
            Type::BOOL => (raw.first() == Some(&1)).to_string(),
            Type::INT2 => i16::from_sql(ty, raw)?.to_string(),
            Type::INT4 => i32::from_sql(ty, raw)?.to_string(),
            Type::INT8 => i64::from_sql(ty, raw)?.to_string(),
            Type::FLOAT4 => f32::from_sql(ty, raw)?.to_string(),
            Type::FLOAT8 => f64::from_sql(ty, raw)?.to_string(),
            Type::BYTEA => raw.iter().map(|x| format!("{x:02x}")).collect(),
            ref t => return Err(format!("no text form for column type {t} in the bench").into()),
        };
        Ok(Text(Some(s)))
    }

    fn from_sql_null(_: &Type) -> Result<Self, Box<dyn std::error::Error + Sync + Send>> {
        Ok(Text(None))
    }

    fn accepts(_: &Type) -> bool {
        true
    }
}

/// Every row as a node of text fields (NULL columns left out, as a node has no absent field).
pub fn nodes(rows: &[Row], type_name: &str) -> Result<Vec<Node>, String> {
    let mut out = Vec::with_capacity(rows.len());
    for row in rows {
        let mut fields = Vec::with_capacity(row.len());
        for (i, c) in row.columns().iter().enumerate() {
            let Text(v) = row.try_get(i).map_err(|e| e.to_string())?;
            if let Some(v) = v {
                fields.push((c.name().to_string(), v));
            }
        }
        out.push(Node { type_name: type_name.to_string(), depth: 0, key: vec![], fields });
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(ty: Type, raw: &[u8]) -> Option<String> {
        Text::from_sql(&ty, raw).unwrap().0
    }

    /// The text forms the native client gives the same values (native.rs, `value`): strings
    /// without trailing pad blanks, integers in decimal; NULL is absent.
    #[test]
    fn columns_as_the_native_client_writes_fields() {
        assert_eq!(text(Type::BPCHAR, b"EUR  ").as_deref(), Some("EUR"));
        assert_eq!(text(Type::VARCHAR, b"Customer 7").as_deref(), Some("Customer 7"));
        assert_eq!(text(Type::INT4, &(-42i32).to_be_bytes()).as_deref(), Some("-42"));
        assert_eq!(text(Type::INT8, &7_000_000_000i64.to_be_bytes()).as_deref(), Some("7000000000"));
        assert_eq!(Text::from_sql_null(&Type::TEXT).unwrap().0, None);
        assert!(Text::from_sql(&Type::NUMERIC, &[0, 0]).is_err(), "a type without a text form is refused");
    }
}
