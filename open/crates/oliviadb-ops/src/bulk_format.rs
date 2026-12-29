// SPDX-License-Identifier: Apache-2.0
//! Streaming interchange for schema-mapped records, independent of the database transport.

use oliviadb_dli::Runtime;
use oliviadb_dli::dbd::Dbd;
use oliviadb_dli_view::unload::{TwinState, UnloadReader, UnloadWriter};
use parquet::basic::{Compression, ZstdLevel};
use parquet::data_type::{ByteArray, ByteArrayType};
use parquet::file::{properties::WriterProperties, reader::FileReader, serialized_reader::SerializedFileReader, writer::SerializedFileWriter};
use parquet::record::{Field, reader::RowIter};
use parquet::schema::parser::parse_message_type;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::fs::File;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::Path;
use std::sync::Arc;

const HEADER: [&str; 2] = ["path", "fields"];
const PARQUET_SCHEMA: &str = "message oliviadb_bulk { REQUIRED BINARY path (UTF8); REQUIRED BINARY fields (UTF8); }";
/// Whether `fields` are the two columns `path` and `fields`, in that order, each REQUIRED BINARY that is
/// UTF-8 text: annotated `UTF8` (the converted type this crate writes) or `STRING` (the logical type
/// that Apache Spark and parquet-mr write, which also carries `UTF8`). Parquet Format, "Logical Types".
fn has_bulk_columns(fields: &[parquet::schema::types::TypePtr]) -> bool {
    use parquet::basic::{ConvertedType, LogicalType, Repetition, Type as Physical};
    fields.len() == 2
        && fields.iter().zip(HEADER).all(|(f, name)| {
            f.is_primitive()
                && f.name() == name
                && f.get_physical_type() == Physical::BYTE_ARRAY
                && f.get_basic_info().repetition() == Repetition::REQUIRED
                && (f.get_basic_info().converted_type() == ConvertedType::UTF8 || matches!(f.get_basic_info().logical_type_ref(), Some(LogicalType::String)))
        })
}

const MAX_LINE: u64 = 1024 * 1024;

#[derive(Debug, Clone, Copy, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
pub enum Format {
    Ndjson,
    Csv,
    /// Export only: one column per field, one file per record type (for tools that read tables).
    CsvTable,
    Parquet,
    ImsUnload,
}

impl Format {
    pub fn parse(name: &str) -> Result<Self, String> {
        match name {
            "ndjson" => Ok(Self::Ndjson),
            "csv" => Ok(Self::Csv),
            "csv-table" => Ok(Self::CsvTable),
            "parquet" => Ok(Self::Parquet),
            "ims-unload" => Ok(Self::ImsUnload),
            _ => Err("format must be ndjson, csv, csv-table, parquet or ims-unload".into()),
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Ndjson => "ndjson",
            Self::Csv => "csv",
            Self::CsvTable => "csv-table",
            Self::Parquet => "parquet",
            Self::ImsUnload => "ims-unload",
        }
    }

    pub fn extension(self) -> &'static str {
        match self {
            Self::Ndjson => "ndjson",
            Self::Csv | Self::CsvTable => "csv",
            Self::Parquet => "parquet",
            Self::ImsUnload => "unl",
        }
    }
}

/// `path` is an externally visible schema path, not a physical store key.
#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Record {
    pub path: String,
    pub fields: Map<String, Value>,
}

impl Record {
    fn from_columns(path: &str, fields: &str) -> Result<Self, String> {
        Ok(Self { path: path.into(), fields: serde_json::from_str(fields).map_err(err)? })
    }
}

fn err(e: impl std::fmt::Display) -> String {
    e.to_string()
}

/// Stream from one file. Parquet columns must be the two named UTF-8 envelope columns.
pub fn read(format: Format, file: File) -> Result<Box<dyn Iterator<Item = Result<Record, String>>>, String> {
    match format {
        Format::Ndjson => {
            let mut reader = BufReader::new(file);
            let mut line = Vec::new();
            let mut failed = false;
            let mut number = 0u64;
            Ok(Box::new(std::iter::from_fn(move || {
                if failed {
                    return None;
                }
                line.clear();
                number += 1;
                let result = match (&mut reader).take(MAX_LINE + 1).read_until(b'\n', &mut line) {
                    Ok(0) => return None,
                    Ok(n) if n as u64 > MAX_LINE => Err(format!("line {number}: NDJSON row exceeds 1 MiB")),
                    // serde counts lines inside the one row it was given: name the line of the file
                    Ok(_) => serde_json::from_slice(&line).map_err(|x| {
                        let text = x.to_string();
                        let what = text.rsplit_once(" at line ").map_or(text.as_str(), |(what, _)| what);
                        format!("line {number}, column {}: {what}", x.column())
                    }),
                    Err(e) => Err(err(e)),
                };
                failed = result.is_err();
                Some(result)
            })))
        }
        Format::Csv => {
            let mut reader = csv::Reader::from_reader(file);
            if reader.headers().map_err(err)?.iter().ne(HEADER) {
                return Err("CSV header must be path,fields".into());
            }
            Ok(Box::new(reader.into_records().map(|row| {
                let row = row.map_err(err)?;
                let path = row.get(0).ok_or("CSV row needs path and fields")?;
                Record::from_columns(path, row.get(1).ok_or("CSV row needs path and fields")?)
            })))
        }
        Format::Parquet => {
            let reader = SerializedFileReader::new(file).map_err(err)?;
            if !has_bulk_columns(reader.metadata().file_metadata().schema().get_fields()) {
                return Err("Parquet must have required UTF-8 columns path and fields, in that order".into());
            }
            let rows = RowIter::from_file_into(Box::new(reader));
            Ok(Box::new(rows.map(|row| {
                let row = row.map_err(err)?;
                let cols = row.into_columns();
                match cols.as_slice() {
                    [(_, Field::Str(path)), (_, Field::Str(fields))] => Record::from_columns(path, fields),
                    _ => Err("invalid Parquet bulk row".into()),
                }
            })))
        }
        Format::ImsUnload => Err("ims-unload format requires a DBD (use read_ims_file)".into()),
        Format::CsvTable => Err("csv-table is an export format (types and nulls do not survive a table of text); load a csv, ndjson or parquet export".into()),
    }
}

/// Encode one independently readable part, including a header/footer when required.
pub fn write(format: Format, file: &mut File, records: &[Record]) -> Result<(), String> {
    write_with(format, file, records, None)
}

/// Encode one independently readable part; `ims` is required when `format == Format::ImsUnload`.
pub fn write_with(format: Format, file: &mut File, records: &[Record], ims: Option<(&Dbd, Runtime)>) -> Result<(), String> {
    match format {
        Format::Ndjson => {
            let mut writer = std::io::BufWriter::new(file);
            for record in records {
                serde_json::to_writer(&mut writer, record).map_err(err)?;
                writer.write_all(b"\n").map_err(err)?;
            }
            writer.flush().map_err(err)?;
        }
        Format::Csv => {
            let mut writer = csv::Writer::from_writer(file);
            writer.write_record(HEADER).map_err(err)?;
            for record in records {
                let fields = serde_json::to_string(&record.fields).map_err(err)?;
                writer.write_record([&record.path, &fields]).map_err(err)?;
            }
            writer.flush().map_err(err)?;
        }
        Format::Parquet => {
            let schema = Arc::new(parse_message_type(PARQUET_SCHEMA).map_err(err)?);
            let props = WriterProperties::builder().set_compression(Compression::ZSTD(ZstdLevel::default())).build();
            let mut writer = SerializedFileWriter::new(file, schema, Arc::new(props)).map_err(err)?;
            if !records.is_empty() {
                let mut group = writer.next_row_group().map_err(err)?;
                let paths: Vec<_> = records.iter().map(|r| ByteArray::from(r.path.as_bytes())).collect();
                let fields = records.iter().map(|r| serde_json::to_vec(&r.fields).map(ByteArray::from)).collect::<Result<Vec<_>, _>>().map_err(err)?;
                for values in [&paths, &fields] {
                    let mut column = group.next_column().map_err(err)?.ok_or("missing Parquet column")?;
                    column.typed::<ByteArrayType>().write_batch(values, None, None).map_err(err)?;
                    column.close().map_err(err)?;
                }
                group.close().map_err(err)?;
            }
            writer.close().map_err(err)?;
        }
        Format::CsvTable => return Err("csv-table files are written per record type (write_table)".into()),
        Format::ImsUnload => {
            let (dbd, rt) = ims.ok_or("ims-unload format requires a DBD")?;
            let mut writer = UnloadWriter::new(dbd, rt, file)?;
            for record in records {
                writer.write_record(&record.path, &record.fields, false)?;
            }
            writer.finish()?;
        }
    }
    Ok(())
}

/// The record type a path names: the type segment of its last level (`Customer/C1/Account/A1`
/// is `Account`).
pub fn record_type(path: &str) -> &str {
    let segs: Vec<&str> = path.trim_matches('/').split('/').collect();
    segs.len().checked_sub(2).map_or("", |i| segs[i])
}

/// One table of a tabular CSV export: the header `path` and one column per field name found
/// in these records (sorted), a row per record. Text is as it is, numbers and booleans as
/// written in JSON, an absent field or null is an empty cell, an array or object is its JSON.
/// Returns the columns (after `path`).
pub fn write_table(file: &mut File, records: &[Record]) -> Result<Vec<String>, String> {
    let mut columns: Vec<String> = records.iter().flat_map(|r| r.fields.keys().cloned()).collect::<std::collections::BTreeSet<_>>().into_iter().collect();
    if columns.iter().any(|c| c == "path") {
        return Err("a field named path cannot be a column next to the path column; use --format csv or ndjson".into());
    }
    columns.sort();
    let mut writer = csv::Writer::from_writer(file);
    writer.write_record(std::iter::once("path").chain(columns.iter().map(String::as_str))).map_err(err)?;
    for record in records {
        let cells = columns.iter().map(|c| match record.fields.get(c) {
            None | Some(Value::Null) => String::new(),
            Some(Value::String(s)) => s.clone(),
            Some(v) => v.to_string(),
        });
        writer.write_record(std::iter::once(record.path.clone()).chain(cells)).map_err(err)?;
    }
    writer.flush().map_err(err)?;
    Ok(columns)
}

/// Stream records from one `ims-unload` (`HDBUNL01`/`HDBUNL02`) file, threading twin
/// counters across multi-part files.
pub fn read_ims_file(
    dbd: &Dbd,
    rt: Runtime,
    path: &Path,
    twins: TwinState,
    // EBCDIC data for a database with EBCDIC key order.
    ordered_from_ebcdic: bool,
    mut on_record: impl FnMut(Record) -> Result<(), String>,
) -> Result<TwinState, String> {
    let file = BufReader::new(File::open(path).map_err(err)?);
    let mut reader = UnloadReader::with_twin_state(dbd, rt, file, twins)?;
    if ordered_from_ebcdic {
        reader.refuse_u00ff_in_keys();
    }
    while let Some((rec_path, fields)) = reader.next_record()? {
        on_record(Record { path: rec_path, fields })?;
    }
    Ok(reader.into_twin_state())
}

pub fn read_path(format: Format, path: &Path) -> Result<Box<dyn Iterator<Item = Result<Record, String>>>, String> {
    read(format, File::open(path).map_err(err)?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_bad_ndjson_row_names_its_line_in_the_file() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("bad.ndjson");
        std::fs::write(&path, "{\"path\":\"A/1\",\"fields\":{}}\n{\"path\":\"A/2\",\"fields\":{}}\n{\"path\":\"A/3\",\"fields\":{}}\nnot json\n").unwrap();
        let e = read_path(Format::Ndjson, &path).unwrap().collect::<Result<Vec<_>, _>>().unwrap_err();
        assert!(e.starts_with("line 4, column 2: expected ident"), "{e}");
    }

    #[test]
    fn round_trip_typed_fields_in_each_format() {
        let rows: Vec<Record> = serde_json::from_value(json!([
            {"path":"Account/a%2Fb", "fields":{"text":"comma, newline\n and \"quotes\"", "bool":true, "int":-7, "big":"9007199254740993", "decimal":"1.23", "missing":null}},
            {"path":"Account/second/Child/1", "fields":{}},
            {"path":"Database/Root/key", "fields":{"unicode":"𐐷", "array":[1,2], "mask":"***"}}
        ])).unwrap();
        let temp = tempfile::tempdir().unwrap();
        for format in [Format::Ndjson, Format::Csv, Format::Parquet] {
            let path = temp.path().join(format.extension());
            for records in [rows.as_slice(), &[]] {
                write(format, &mut File::create(&path).unwrap(), records).unwrap();
                if format == Format::Parquet {
                    let bytes = std::fs::read(&path).unwrap();
                    assert_eq!(&bytes[..4], b"PAR1");
                    assert_eq!(&bytes[bytes.len() - 4..], b"PAR1");
                }
                assert_eq!(read_path(format, &path).unwrap().collect::<Result<Vec<_>, _>>().unwrap(), records);
            }
        }
    }

    /// A file as Apache Spark writes it (`required binary path (STRING)`: the logical type STRING, snappy
    /// compression), which a load must accept as it accepts this crate's own `(UTF8)` columns. The schema
    /// text is the one Spark 3.5 printed for a DataFrame with two non-nullable string columns.
    #[test]
    fn parquet_with_string_logical_type_is_read() {
        use parquet::data_type::ByteArray;
        let schema = Arc::new(parse_message_type("message spark_schema { required binary path (STRING); required binary fields (STRING); }").unwrap());
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("spark.parquet");
        let props = Arc::new(WriterProperties::builder().set_compression(Compression::SNAPPY).build());
        let mut writer = SerializedFileWriter::new(File::create(&path).unwrap(), schema, props).unwrap();
        let mut group = writer.next_row_group().unwrap();
        for values in [["Part/P1", "Part/P2"], ["{\"a\":\"1\"}", "{}"]] {
            let mut col = group.next_column().unwrap().unwrap();
            let data: Vec<ByteArray> = values.iter().map(|v| ByteArray::from(*v)).collect();
            col.typed::<ByteArrayType>().write_batch(&data, None, None).unwrap();
            col.close().unwrap();
        }
        group.close().unwrap();
        writer.close().unwrap();
        let rows = read_path(Format::Parquet, &path).unwrap().collect::<Result<Vec<_>, _>>().unwrap();
        assert_eq!(rows.len(), 2);
        assert_eq!(serde_json::to_value(&rows[0]).unwrap(), json!({"path":"Part/P1","fields":{"a":"1"}}));
        // Other columns are still refused.
        let other = Arc::new(parse_message_type("message m { optional binary path (STRING); required binary fields (STRING); }").unwrap());
        let p2 = temp.path().join("optional.parquet");
        let mut w = SerializedFileWriter::new(File::create(&p2).unwrap(), other, Arc::new(WriterProperties::builder().build())).unwrap();
        let mut g = w.next_row_group().unwrap();
        let mut c = g.next_column().unwrap().unwrap();
        c.typed::<ByteArrayType>().write_batch(&[ByteArray::from("Part/P1")], Some(&[1]), None).unwrap();
        c.close().unwrap();
        let mut c = g.next_column().unwrap().unwrap();
        c.typed::<ByteArrayType>().write_batch(&[ByteArray::from("{}")], None, None).unwrap();
        c.close().unwrap();
        g.close().unwrap();
        w.close().unwrap();
        assert!(read_path(Format::Parquet, &p2).err().unwrap().to_string().contains("required UTF-8 columns"));
    }

    #[test]
    fn tabular_csv_has_a_column_per_field() {
        let rows: Vec<Record> = serde_json::from_value(json!([
            {"path":"Customer/C1/Account/A1", "fields":{"balance":"12.50", "open":true, "n":3, "note":"a, \"b\"", "tags":[1,2]}},
            {"path":"Customer/C1/Account/A2", "fields":{"balance":"0.00", "gone":null}}
        ]))
        .unwrap();
        assert_eq!(record_type(&rows[0].path), "Account");
        assert_eq!(record_type("Customer/C1"), "Customer");
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("t.csv");
        let cols = write_table(&mut File::create(&path).unwrap(), &rows).unwrap();
        assert_eq!(cols, ["balance", "gone", "n", "note", "open", "tags"]);
        let mut r = csv::Reader::from_path(&path).unwrap();
        assert_eq!(r.headers().unwrap().iter().collect::<Vec<_>>(), ["path", "balance", "gone", "n", "note", "open", "tags"]);
        let got: Vec<Vec<String>> = r.records().map(|x| x.unwrap().iter().map(String::from).collect()).collect();
        assert_eq!(got[0], ["Customer/C1/Account/A1", "12.50", "", "3", "a, \"b\"", "true", "[1,2]"]);
        assert_eq!(got[1], ["Customer/C1/Account/A2", "0.00", "", "", "", "", ""]);
        let clash: Vec<Record> = serde_json::from_value(json!([{"path":"T/1", "fields":{"path":"x"}}])).unwrap();
        assert!(write_table(&mut File::create(&path).unwrap(), &clash).is_err());
        assert!(read_path(Format::CsvTable, &path).is_err());
    }

    #[test]
    fn round_trip_ims_unload_hierarchy_with_twins() {
        let dbd = Dbd::parse(
            "         DBD   NAME=PARTDB,ACCESS=(HIDAM,VSAM)
         SEGM  NAME=PART,PARENT=0,BYTES=24
         FIELD NAME=(PARTNO,SEQ,U),BYTES=8,START=1,TYPE=C
         FIELD NAME=DESC,BYTES=12,START=9,TYPE=C
         FIELD NAME=PRICE,BYTES=4,START=21,TYPE=P
         SEGM  NAME=NOTE,PARENT=PART,BYTES=10
         FIELD NAME=TEXT,BYTES=10,START=1,TYPE=C
         DBDGEN
         FINISH
         END
",
        )
        .unwrap();
        let rows: Vec<Record> = serde_json::from_value(json!([
            {"path":"PARTDB/PART/P001", "fields":{"PARTNO":"P001","DESC":"WIDGET","PRICE":"1250"}},
            {"path":"PARTDB/PART/P001/NOTE/~01", "fields":{"TEXT":"FIRST"}},
            {"path":"PARTDB/PART/P001/NOTE/~02", "fields":{"TEXT":"SECOND"}}
        ]))
        .unwrap();
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("part-000000.unl");
        write_with(Format::ImsUnload, &mut File::create(&path).unwrap(), &rows, Some((&dbd, Runtime::EBCDIC))).unwrap();
        let bytes = std::fs::read(&path).unwrap();
        assert_eq!(&bytes[..8], b"HDBUNL01");
        let mut got = vec![];
        read_ims_file(&dbd, Runtime::EBCDIC, &path, TwinState::new(), false, |r| {
            got.push(r);
            Ok(())
        })
        .unwrap();
        assert_eq!(got, rows);
    }

    #[test]
    fn malformed_records_are_errors_not_empty_data() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("input");
        for (format, bytes) in
            [(Format::Ndjson, &b"{\"path\":\"A/1\",\"fields\":42}\n"[..]), (Format::Csv, &b"path,fields\nA/1,42\n"[..]), (Format::Parquet, &b"PAR1"[..])]
        {
            std::fs::write(&path, bytes).unwrap();
            assert!(read_path(format, &path).and_then(|it| it.collect::<Result<Vec<_>, _>>()).is_err());
        }
    }
}
