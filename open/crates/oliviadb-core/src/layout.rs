// SPDX-License-Identifier: AGPL-3.0-only OR LicenseRef-OliviaDB-Commercial
//! Layouts: the byte-level description of one node type's data (`spec/schema.md` 4.1),
//! as the layout registry keeps them. A layout comes as JSON (from a Java class, a
//! copybook, a DBD, the schema language); its identity is the SHA-256 of its canonical
//! JSON without `source` (4.2), so the same bytes described by several sources are one
//! layout.

use crate::error::{Error, Result};
use crate::json::Json;
use crate::sha256;
use std::collections::BTreeMap;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Encoding {
    /// Characters in a coded character set (CCSID).
    Char(u32),
    Zoned,
    Packed,
    BinaryBe,
    BinaryLe,
    FloatHex,
    FloatIeee,
    Bytes,
}

impl Encoding {
    pub fn parse(s: &str) -> Option<Encoding> {
        Some(match s {
            "zoned" => Encoding::Zoned,
            "packed" => Encoding::Packed,
            "binary-be" => Encoding::BinaryBe,
            "binary-le" => Encoding::BinaryLe,
            "float-hex" => Encoding::FloatHex,
            "float-ieee" => Encoding::FloatIeee,
            "bytes" => Encoding::Bytes,
            _ => {
                let n = s.strip_prefix("char(")?.strip_suffix(')')?;
                Encoding::Char(n.parse().ok()?)
            }
        })
    }

    pub fn numeric(&self) -> bool {
        matches!(self, Encoding::Zoned | Encoding::Packed | Encoding::BinaryBe | Encoding::BinaryLe)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Field {
    pub number: u32,
    pub name: String,
    pub offset: usize,
    pub length: usize,
    pub encoding: Encoding,
    pub scale: u32,
    pub signed: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Variant {
    /// The number of the discriminator field.
    pub discriminator: u32,
    /// Its values (as decoded text) that select the variant.
    pub values: Vec<String>,
    pub fields: Vec<Field>,
}

/// The largest source text a registration carries (bytes of UTF-8).
pub const MAX_SOURCE_TEXT: usize = 1 << 20;

/// Where a layout came from (metadata of the registry, not part of the identity): its kind
/// (`copybook`, `java`, `dsl`, ...), a name, and optionally the source text itself (the
/// copybook, the class, the schema) with its digest, `sha256:` and the SHA-256 of the text's
/// UTF-8 bytes in lower-case hexadecimal (`spec/schema.md` 4.2).
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct Source {
    pub kind: String,
    pub name: String,
    pub digest: Option<String>,
    /// The source text; kept by the registry under its digest, never part of the source's
    /// JSON ([`Source::to_json`]).
    pub text: Option<String>,
}

/// `sha256:` and the SHA-256 of a source text, as [`Source::digest`] holds it.
pub fn text_digest(text: &str) -> String {
    format!("sha256:{}", sha256::hex(&sha256::digest(text.as_bytes())))
}

impl Source {
    /// A source without text.
    pub fn named(kind: &str, name: &str) -> Source {
        Source { kind: kind.into(), name: name.into(), digest: None, text: None }
    }

    /// A source with its text (the digest computed from it).
    pub fn with_text(kind: &str, name: &str, text: &str) -> Source {
        Source { kind: kind.into(), name: name.into(), digest: Some(text_digest(text)), text: Some(text.into()) }
    }

    /// The source as the registry identifies it: kind, name and digest (the text is kept
    /// apart, under its digest).
    pub fn to_json(&self) -> Json {
        let mut o = BTreeMap::new();
        o.insert("kind".into(), Json::Str(self.kind.clone()));
        o.insert("name".into(), Json::Str(self.name.clone()));
        if let Some(d) = &self.digest {
            o.insert("digest".into(), Json::Str(d.clone()));
        }
        Json::Obj(o)
    }

    /// The source from its JSON form: `kind`, `name`, and optionally `text` and `digest`.
    /// With `text`, the digest is computed from it; a `digest` given with it must be that
    /// digest. A text longer than [`MAX_SOURCE_TEXT`] is refused.
    pub fn from_json(j: &Json) -> Result<Source> {
        let s = |k: &str| j.get(k).and_then(|v| v.as_str()).map(String::from);
        let text = match j.get("text") {
            None | Some(Json::Null) => None,
            Some(Json::Str(t)) => Some(t.clone()),
            Some(_) => return Err(bad("the source's text is not a string")),
        };
        let mut digest = s("digest");
        if let Some(t) = &text {
            if t.len() > MAX_SOURCE_TEXT {
                return Err(bad(format!("the source text has {} bytes, more than the {MAX_SOURCE_TEXT} a registration carries", t.len())));
            }
            let d = text_digest(t);
            if digest.as_ref().is_some_and(|g| *g != d) {
                return Err(bad(format!("the source's digest {} is not the digest of its text, {d}", digest.unwrap_or_default())));
            }
            digest = Some(d);
        }
        Ok(Source { kind: s("kind").ok_or_else(|| bad("source without kind"))?, name: s("name").ok_or_else(|| bad("source without name"))?, digest, text })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Layout {
    pub node_type: String,
    pub length: usize,
    pub fields: Vec<Field>,
    pub variants: Vec<Variant>,
    /// The layout as given, without `source`: what is hashed.
    pub content: Json,
}

fn bad(what: impl Into<String>) -> Error {
    Error::Invalid(format!("layout: {}", what.into()))
}

fn field(j: &Json) -> Result<Field> {
    let int = |k: &str| j.get(k).and_then(|v| v.as_int()).ok_or_else(|| bad(format!("field without {k}")));
    let name = j.get("name").and_then(|v| v.as_str()).ok_or_else(|| bad("field without name"))?.to_string();
    let enc = j.get("encoding").and_then(|v| v.as_str()).ok_or_else(|| bad(format!("field {name} without encoding")))?;
    let encoding = Encoding::parse(enc).ok_or_else(|| bad(format!("field {name}: unknown encoding {enc}")))?;
    let (number, offset, length) = (int("number")?, int("offset")?, int("length")?);
    if number < 1 || offset < 0 || length < 1 || number > u32::MAX as i64 {
        return Err(bad(format!("field {name}: bad number, offset or length")));
    }
    let scale = j.get("scale").and_then(|v| v.as_int()).unwrap_or(0);
    if !(0..=63).contains(&scale) {
        return Err(bad(format!("field {name}: bad scale")));
    }
    Ok(Field {
        number: number as u32,
        name,
        offset: offset as usize,
        length: length as usize,
        encoding,
        scale: scale as u32,
        signed: j.get("signed").and_then(|v| v.as_bool()).unwrap_or(true),
    })
}

impl Layout {
    /// A layout from its JSON form (with or without `source`); checked: fields inside the
    /// length, field numbers unique, discriminators name a field.
    pub fn from_json(j: &Json) -> Result<(Layout, Option<Source>)> {
        let Json::Obj(o) = j else { return Err(bad("not an object")) };
        let mut content = o.clone();
        let source = content.remove("source").map(|s| Source::from_json(&s)).transpose()?;
        let content = Json::Obj(content);
        let node_type = j.get("node_type").and_then(|v| v.as_str()).ok_or_else(|| bad("no node_type"))?.to_string();
        let length = j.get("length").and_then(|v| v.as_int()).filter(|&n| n >= 0).ok_or_else(|| bad("no length"))? as usize;
        let fields = j.get("fields").and_then(|v| v.as_arr()).ok_or_else(|| bad("no fields"))?.iter().map(field).collect::<Result<Vec<_>>>()?;
        let mut variants = vec![];
        for v in j.get("variants").and_then(|v| v.as_arr()).unwrap_or(&[]) {
            let d = v.get("discriminator").and_then(|x| x.as_int()).ok_or_else(|| bad("variant without discriminator"))?;
            let values = v.get("values").and_then(|x| x.as_arr()).ok_or_else(|| bad("variant without values"))?;
            let values =
                values.iter().map(|x| x.as_str().map(String::from).ok_or_else(|| bad("a variant value is not a string"))).collect::<Result<Vec<_>>>()?;
            let fs = v.get("fields").and_then(|x| x.as_arr()).ok_or_else(|| bad("variant without fields"))?.iter().map(field).collect::<Result<Vec<_>>>()?;
            variants.push(Variant { discriminator: d as u32, values, fields: fs });
        }
        let l = Layout { node_type, length, fields, variants, content };
        let mut seen = std::collections::BTreeSet::new();
        for f in l.all_fields() {
            if f.offset + f.length > l.length {
                return Err(bad(format!("{}: field {} ends at {}, after the length {}", l.node_type, f.name, f.offset + f.length, l.length)));
            }
            if !seen.insert(f.number) {
                return Err(bad(format!("{}: field number {} twice", l.node_type, f.number)));
            }
        }
        for v in &l.variants {
            if !l.fields.iter().any(|f| f.number == v.discriminator) {
                return Err(bad(format!("{}: a variant's discriminator {} is not a common field", l.node_type, v.discriminator)));
            }
        }
        Ok((l, source))
    }

    pub fn parse(text: &str) -> Result<(Layout, Option<Source>)> {
        Layout::from_json(&Json::parse(text)?)
    }

    pub fn all_fields(&self) -> impl Iterator<Item = &Field> {
        self.fields.iter().chain(self.variants.iter().flat_map(|v| v.fields.iter()))
    }

    /// The canonical JSON without `source`: what the identity is computed from.
    pub fn canonical(&self) -> String {
        self.content.canonical()
    }

    /// SHA-256 of the canonical JSON.
    pub fn digest(&self) -> [u8; 32] {
        sha256::digest(self.canonical().as_bytes())
    }

    /// `sha256:` and the digest in lower-case hexadecimal.
    pub fn id(&self) -> String {
        format!("sha256:{}", sha256::hex(&self.digest()))
    }

    /// The DBD named in the `ims` extension, if any.
    pub fn dbd(&self) -> Option<&str> {
        self.content.get("ims").and_then(|i| i.get("dbd")).and_then(|d| d.as_str())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The canonical form `spring-data-oliviadb`'s LayoutTest expects of its customer segment
    /// (written by the Java side): Rust reads it, writes it back unchanged, and computes the
    /// same identity whether or not the source is given.
    #[test]
    fn java_layout_round_trip() {
        let canon = "{\"fields\":[{\"encoding\":\"char(37)\",\"length\":6,\"name\":\"CNO\",\"number\":1,\"offset\":0},{\"encoding\":\"char(37)\",\"length\":12,\"name\":\"NAME\",\"number\":2,\"offset\":6},{\"encoding\":\"char(37)\",\"length\":12,\"name\":\"CITY\",\"number\":3,\"offset\":18}],\"ims\":{\"dbd\":\"BANKDB\"},\"length\":30,\"node_type\":\"CUST\",\"variants\":[]}";
        let (l, s) = Layout::parse(canon).unwrap();
        assert!(s.is_none());
        assert_eq!(l.canonical(), canon);
        assert_eq!(l.id(), format!("sha256:{}", sha256::hex(&sha256::digest(canon.as_bytes()))));
        let with_source = canon.replacen(",\"variants\"", ",\"source\":{\"kind\":\"java\",\"name\":\"a.B\"},\"variants\"", 1);
        let (l2, s2) = Layout::parse(&with_source).unwrap();
        assert_eq!(l2.id(), l.id());
        assert_eq!(s2.unwrap().name, "a.B");
        assert_eq!(l.dbd(), Some("BANKDB"));
        assert_eq!(l.fields[2].encoding, Encoding::Char(37));
    }

    /// A source's text is metadata like its name: the layout's identity does not change,
    /// the source's JSON carries the text's digest (SHA-256 of the UTF-8 bytes, FIPS 180-4)
    /// and not the text, and a digest that is not the text's is refused.
    #[test]
    fn source_text() {
        let base = "{\"fields\":[],\"length\":4,\"node_type\":\"X\"}";
        let text = "       01 X-REC.\n          05 X-A PIC X(4).\n";
        let with = base.replacen('{', &format!("{{\"source\":{{\"kind\":\"copybook\",\"name\":\"XREC\",\"text\":{}}},", Json::Str(text.into()).canonical()), 1);
        let (l, s) = Layout::parse(&with).unwrap();
        assert_eq!(l.id(), Layout::parse(base).unwrap().0.id());
        let s = s.unwrap();
        assert_eq!(s.text.as_deref(), Some(text));
        let d = format!("sha256:{}", sha256::hex(&sha256::digest(text.as_bytes())));
        assert_eq!(s.digest.as_deref(), Some(d.as_str()));
        assert_eq!(s.to_json().canonical(), format!("{{\"digest\":\"{d}\",\"kind\":\"copybook\",\"name\":\"XREC\"}}"));
        // The FIPS 180-4 example "abc" (Appendix B.1 of the standard): the digest is SHA-256.
        assert_eq!(text_digest("abc"), "sha256:ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");
        let wrong = with.replacen("\"kind\"", "\"digest\":\"sha256:00\",\"kind\"", 1);
        assert!(Layout::parse(&wrong).unwrap_err().to_string().contains("not the digest of its text"));
        let big = base.replacen('{', &format!("{{\"source\":{{\"kind\":\"java\",\"name\":\"a.B\",\"text\":\"{}\"}},", "x".repeat(MAX_SOURCE_TEXT + 1)), 1);
        assert!(Layout::parse(&big).unwrap_err().to_string().contains("more than"));
    }

    #[test]
    fn refusals() {
        assert!(
            Layout::parse("{\"fields\":[{\"encoding\":\"packed\",\"length\":6,\"name\":\"A\",\"number\":1,\"offset\":5}],\"length\":10,\"node_type\":\"X\"}")
                .is_err()
        );
        assert!(
            Layout::parse("{\"fields\":[{\"encoding\":\"ebcdic\",\"length\":1,\"name\":\"A\",\"number\":1,\"offset\":0}],\"length\":10,\"node_type\":\"X\"}")
                .is_err()
        );
        assert!(
            Layout::parse("{\"fields\":[],\"length\":10,\"node_type\":\"X\",\"variants\":[{\"discriminator\":1,\"values\":[\"P\"],\"fields\":[]}]}").is_err()
        );
    }
}
