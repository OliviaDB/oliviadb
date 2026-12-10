// SPDX-License-Identifier: Apache-2.0
//! The `.olv` language to the IR. The grammar is in `spec/schema.md` 7; every error
//! names the line and column where the text stops making sense.

use crate::ir::*;
use crate::lex::{SyntaxError, Tok, Token, lex};
use oliviadb_core::json::Json;

type Res<T> = Result<T, SyntaxError>;

/// Where the elements of a schema were declared, by key (`aggregate/A`,
/// `node/A/B/C`, `field/A/B/name`, `index/I`, `profile/P`, `grant/P/<n>`,
/// `rows/P/<n>`, `mask/P/<n>`); the checks of [`crate::validate`] report under the same
/// keys.
pub type Spans = std::collections::HashMap<String, (usize, usize)>;

struct P {
    t: Vec<Token>,
    i: usize,
    spans: Spans,
}

impl P {
    fn peek(&self) -> &Tok {
        &self.t[self.i].tok
    }

    fn here(&self) -> (usize, usize) {
        (self.t[self.i].line, self.t[self.i].col)
    }

    fn mark(&mut self, key: String, at: (usize, usize)) {
        self.spans.entry(key).or_insert(at);
    }

    fn err<T>(&self, msg: impl Into<String>) -> Res<T> {
        let (line, col) = self.here();
        Err(SyntaxError { line, col, msg: msg.into() })
    }

    fn expected<T>(&self, what: &str) -> Res<T> {
        self.err(format!("expected {what}, found {}", self.peek()))
    }

    fn bump(&mut self) -> Tok {
        let t = self.t[self.i].tok.clone();
        if self.i + 1 < self.t.len() {
            self.i += 1;
        }
        t
    }

    /// Whether the next token is the (unquoted) word `w`.
    fn is_word(&self, w: &str) -> bool {
        matches!(self.peek(), Tok::Ident { text, quoted: false } if text == w)
    }

    fn eat_word(&mut self, w: &str) -> bool {
        if self.is_word(w) {
            self.bump();
            true
        } else {
            false
        }
    }

    fn word(&mut self, w: &str) -> Res<()> {
        if self.eat_word(w) { Ok(()) } else { self.expected(&format!("'{w}'")) }
    }

    fn is_p(&self, p: &str) -> bool {
        matches!(self.peek(), Tok::P(x) if *x == p)
    }

    fn eat_p(&mut self, p: &str) -> bool {
        if self.is_p(p) {
            self.bump();
            true
        } else {
            false
        }
    }

    fn p(&mut self, p: &str) -> Res<()> {
        if self.eat_p(p) { Ok(()) } else { self.expected(&format!("'{p}'")) }
    }

    fn name(&mut self, what: &str) -> Res<String> {
        match self.peek().clone() {
            Tok::Ident { text, .. } => {
                self.bump();
                Ok(text)
            }
            _ => self.expected(what),
        }
    }

    /// One of several words.
    fn choice(&mut self, words: &[&str]) -> Res<String> {
        for w in words {
            if self.eat_word(w) {
                return Ok(w.to_string());
            }
        }
        self.expected(&words.iter().map(|w| format!("'{w}'")).collect::<Vec<_>>().join(" or "))
    }

    fn int(&mut self, what: &str) -> Res<u64> {
        match self.peek() {
            Tok::Int(n) => {
                let n = *n;
                self.bump();
                Ok(n)
            }
            _ => self.expected(what),
        }
    }

    fn string(&mut self, what: &str) -> Res<String> {
        match self.peek().clone() {
            Tok::Str(s) => {
                self.bump();
                Ok(s)
            }
            _ => self.expected(what),
        }
    }

    fn duration(&mut self) -> Res<String> {
        match self.peek().clone() {
            Tok::Duration(d) => {
                self.bump();
                Ok(d)
            }
            _ => self.expected("a duration (7y, 400d, 1s, ...)"),
        }
    }

    fn json(&mut self) -> Res<Json> {
        match self.peek().clone() {
            Tok::Json(j) => {
                self.bump();
                Ok(j)
            }
            _ => self.expected("a JSON object after ims"),
        }
    }

    fn names_in_parens(&mut self, what: &str) -> Res<Vec<String>> {
        self.p("(")?;
        let mut v = vec![self.name(what)?];
        while self.eat_p(",") {
            v.push(self.name(what)?);
        }
        self.p(")")?;
        Ok(v)
    }

    /// `A/B/C`: type names only.
    fn type_path(&mut self) -> Res<String> {
        let mut s = self.name("a type path")?;
        while self.is_p("/") {
            self.bump();
            s.push('/');
            s.push_str(&self.name("a type name")?);
        }
        Ok(s)
    }

    /// A ref target: `Agg/Child`, or relative `../Child`.
    fn ref_path(&mut self) -> Res<String> {
        let mut s = String::new();
        while self.is_p(".") {
            self.bump();
            self.p(".")?;
            self.p("/")?;
            s.push_str("../");
        }
        s.push_str(&self.type_path()?);
        Ok(s)
    }

    /// A grant path: `Agg/{id}/Child/*/Child/**`.
    fn grant_path(&mut self) -> Res<String> {
        let mut s = self.name("an aggregate name")?;
        while self.eat_p("/") {
            s.push('/');
            if self.eat_p("{") {
                let v = self.name("a key variable")?;
                self.p("}")?;
                s.push_str(&format!("{{{v}}}"));
            } else if self.eat_p("**") {
                s.push_str("**");
                break;
            } else if self.eat_p("*") {
                s.push('*');
            } else {
                s.push_str(&self.name("a type name, {key}, * or **")?);
            }
        }
        Ok(s)
    }

    /// `TypePath.field`.
    fn field_ref(&mut self) -> Res<(String, String)> {
        let path = self.type_path()?;
        self.p(".")?;
        let f = self.name("a field name")?;
        Ok((path, f))
    }

    fn ty(&mut self) -> Res<Type> {
        let (line, col) = self.here();
        let w = self.name("a type")?;
        let num = |p: &mut P, what: &str| -> Res<u32> {
            let n = p.int(what)?;
            u32::try_from(n).or_else(|_| p.err(format!("{n} is too large")))
        };
        Ok(match w.as_str() {
            "string" => {
                self.p("(")?;
                let len = num(self, "a length")?;
                let collation = if self.eat_p(",") {
                    let mut c = self.name("a collation")?;
                    if self.eat_p("(") {
                        c.push_str(&format!("({})", self.int("a code page")?));
                        self.p(")")?;
                    }
                    Some(c)
                } else {
                    None
                };
                self.p(")")?;
                Type::String { len, collation }
            }
            "bytes" => {
                self.p("(")?;
                let n = num(self, "a length")?;
                self.p(")")?;
                Type::Bytes(n)
            }
            "decimal" => {
                self.p("(")?;
                let pr = self.int("a precision")?;
                let sc = if self.eat_p(",") { self.int("a scale")? } else { 0 };
                self.p(")")?;
                if pr == 0 || pr > 63 || sc > pr {
                    return self.err(format!("decimal({pr},{sc}): precision 1 to 63, scale at most the precision"));
                }
                Type::Decimal { precision: pr as u8, scale: sc as u8 }
            }
            "enum" => {
                self.p("{")?;
                let mut vals = vec![];
                loop {
                    let name = self.name("an enum member")?;
                    self.p("=")?;
                    let value = self.string("the member's stored value (a string)")?;
                    let label = match self.peek() {
                        Tok::Str(_) => Some(self.string("a label")?),
                        _ => None,
                    };
                    vals.push(EnumValue { name, value, label });
                    if !self.eat_p(",") {
                        break;
                    }
                    if self.is_p("}") {
                        break;
                    }
                }
                self.p("}")?;
                Type::Enum(vals)
            }
            "ref" => {
                let target = self.ref_path()?;
                Type::Ref { target, on_delete: self.on_delete()? }
            }
            other => match crate::canon::parse_type_text(other) {
                Some(t @ (Type::Int { .. } | Type::Date | Type::Timestamp | Type::Bool | Type::Float64 | Type::Text)) => t,
                _ => {
                    return Err(SyntaxError {
                        line,
                        col,
                        msg: format!(
                            "unknown type {other:?} (string(n), bytes(n), int8..int64, uint8..uint64, decimal(p,s), date, timestamp, bool, float64, text, enum {{...}}, ref)"
                        ),
                    });
                }
            },
        })
    }

    fn on_delete(&mut self) -> Res<OnDelete> {
        if self.eat_word("on") {
            self.word("delete")?;
            let w = self.choice(&["restrict", "cascade", "keep"])?;
            Ok(OnDelete::from_word(&w).unwrap())
        } else {
            Ok(OnDelete::Restrict)
        }
    }

    fn key_part(&mut self) -> Res<KeyPart> {
        let name = self.name("a key part name")?;
        self.p(":")?;
        let ty = self.ty()?;
        let desc = self.eat_word("desc");
        Ok(KeyPart { name, ty, desc })
    }

    fn field(&mut self) -> Res<Field> {
        let n = self.int("a field number")?;
        let number = u32::try_from(n).or_else(|_| self.err(format!("field number {n} is too large")))?;
        if number == 0 {
            return self.err("field numbers start at 1");
        }
        let name = self.name("a field name")?;
        self.p(":")?;
        let ty = self.ty()?;
        let mut f = Field { number, name, ty, pii: None, label: None, description: None, ims: None };
        loop {
            if self.eat_word("pii") {
                f.pii = Some(if self.eat_p("(") {
                    let c = self.name("a personal-data class")?;
                    self.p(")")?;
                    c
                } else {
                    "personal".into()
                });
            } else if self.eat_word("description") {
                f.description = Some(self.string("a description")?);
            } else if self.eat_word("ims") {
                f.ims = Some(self.json()?);
            } else if let Tok::Str(_) = self.peek() {
                f.label = Some(self.string("a label")?);
            } else {
                break;
            }
        }
        Ok(f)
    }

    /// The statements of a node body up to `}`; `agg` collects the aggregate-level
    /// statements when this is an aggregate's body.
    fn node_body(&mut self, n: &mut NodeType, path: &str, mut agg: Option<&mut Aggregate>) -> Res<()> {
        let mut twins_set = false;
        loop {
            if self.eat_p("}") {
                break;
            }
            let (line, col) = self.here();
            let at = |msg: String| SyntaxError { line, col, msg };
            match self.peek().clone() {
                Tok::Int(_) => {
                    let f = self.field()?;
                    self.spans.insert(format!("field/{path}/{}", f.name), (line, col));
                    n.fields.push(f);
                }
                Tok::Ident { text, quoted: false } => match text.as_str() {
                    "key" if agg.is_some() => {
                        self.bump();
                        if !n.key.is_empty() {
                            return Err(at("a second key line (write the parts in one: key a: T, b: U)".into()));
                        }
                        n.key.push(self.key_part()?);
                        while self.eat_p(",") {
                            n.key.push(self.key_part()?);
                        }
                        n.twins = if self.eat_word("duplicate") { Twins::Duplicate } else { Twins::Unique };
                        n.key_format = 2;
                        if self.eat_word("format") {
                            n.key_format = self.key_format()?;
                        }
                        twins_set = true;
                    }
                    "ordered" if agg.is_some() => {
                        self.bump();
                        if twins_set {
                            return Err(at("ordered: the root already has a key".into()));
                        }
                        n.twins = Twins::Ordered;
                    }
                    "child" => {
                        self.bump();
                        let c = self.child(path, (line, col))?;
                        if n.children.iter().any(|x| x.name == c.name) {
                            return Err(at(format!("{}: a second child type of this name", c.name)));
                        }
                        n.children.push(c);
                    }
                    "variant" => {
                        self.bump();
                        let v = self.variant(n, path)?;
                        n.variants.push(v);
                    }
                    "ref" => {
                        self.bump();
                        let name = self.name("the relationship's name")?;
                        self.p("->")?;
                        let target = self.ref_path()?;
                        let on_delete = self.on_delete()?;
                        let ims = if self.eat_word("ims") { Some(self.json()?) } else { None };
                        n.refs.push(Ref { name, target, on_delete, ims });
                    }
                    "tier" => {
                        self.bump();
                        let level = self.name("a tier name")?;
                        self.word("after")?;
                        n.tier = Some(Tier { level, after: self.duration()? });
                    }
                    "listing" => {
                        self.bump();
                        self.word("index")?;
                        let include = if self.eat_word("include") { self.names_in_parens("an included field")? } else { vec![] };
                        if n.listing_index.is_some() {
                            return Err(at("a second listing index on one type".to_string()));
                        }
                        n.listing_index = Some(include);
                    }
                    "code" => {
                        self.bump();
                        let c = self.int("a type code")?;
                        n.code = Some(u16::try_from(c).map_err(|_| at(format!("code {c} is out of range (0 to 65535)")))?);
                    }
                    "ims" => {
                        self.bump();
                        if let Some(a) = agg.as_mut().filter(|_| self.is_word("aggregate")) {
                            self.bump();
                            a.ims = Some(self.json()?);
                        } else {
                            n.ims = Some(self.json()?);
                        }
                    }
                    "placement" if agg.is_some() => {
                        self.bump();
                        self.word("hash")?;
                        let on = self.names_in_parens("a key part")?;
                        self.word("buckets")?;
                        let buckets = self.int("a number of buckets")?;
                        agg.as_mut().unwrap().placement = Some(Placement { on, buckets });
                    }
                    "partition" if agg.is_some() => {
                        self.bump();
                        self.word("by")?;
                        self.word("range")?;
                        let on = self.names_in_parens("a key part")?;
                        agg.as_mut().unwrap().partition = Some(Partition { on });
                    }
                    "residency" if agg.is_some() => {
                        self.bump();
                        let r = self.name("a residency label")?;
                        agg.as_mut().unwrap().residency = Some(r);
                    }
                    "history" if agg.is_some() => {
                        self.bump();
                        let d = self.duration()?;
                        agg.as_mut().unwrap().history = Some(d);
                    }
                    "subject" if agg.is_some() => {
                        self.bump();
                        let s = self.name("the subject field")?;
                        agg.as_mut().unwrap().subject = Some(s);
                    }
                    _ => return self.expected("a field (number name: type), child, variant, ref, tier, listing index, code, ims or '}'"),
                },
                _ => return self.expected("a field (number name: type), child, variant, ref, tier, listing index, code, ims or '}'"),
            }
        }
        if n.key.is_empty() {
            n.key_format = 1;
        }
        Ok(())
    }

    fn key_format(&mut self) -> Res<u8> {
        match self.int("a key format (1 or 2)")? {
            1 => Ok(1),
            2 => Ok(2),
            k => self.err(format!("key format {k}: 1 (raw bytes) or 2 (typed)")),
        }
    }

    fn child(&mut self, parent: &str, at: (usize, usize)) -> Res<NodeType> {
        let mut n = NodeType::new(&self.name("the child type's name")?);
        let path = format!("{parent}/{}", n.name);
        self.mark(format!("node/{path}"), at);
        if self.eat_p("[") {
            n.key.push(self.key_part()?);
            while self.eat_p(",") {
                n.key.push(self.key_part()?);
            }
            self.p("]")?;
            n.key_format = 2;
            n.twins = Twins::Duplicate;
        }
        loop {
            if self.eat_word("unique") {
                n.twins = Twins::Unique;
            } else if self.eat_word("duplicate") {
                n.twins = Twins::Duplicate;
            } else if self.is_word("ordered") {
                if !n.key.is_empty() {
                    return self.err("ordered: a keyed type is ordered by its key (unique or duplicate)");
                }
                self.bump();
            } else if self.eat_word("format") {
                n.key_format = self.key_format()?;
            } else {
                break;
            }
        }
        if n.key.is_empty() && n.twins != Twins::Ordered {
            return self.err(format!("{}: unique or duplicate needs a key [name: type]", n.name));
        }
        self.p("{")?;
        self.node_body(&mut n, &path, None)?;
        Ok(n)
    }

    fn variant(&mut self, n: &NodeType, path: &str) -> Res<Variant> {
        self.word("on")?;
        let (line, col) = self.here();
        let fname = self.name("the discriminating field")?;
        let Some(df) = n.fields.iter().find(|f| f.name == fname) else {
            return Err(SyntaxError { line, col, msg: format!("variant on {fname}: no field {fname} declared before it in {}", n.name) });
        };
        let (discriminator, members) = (df.number, if let Type::Enum(v) = &df.ty { v.clone() } else { vec![] });
        self.p("{")?;
        let mut cases = vec![];
        while !self.eat_p("}") {
            let mut values = vec![];
            loop {
                let (line, col) = self.here();
                match self.peek().clone() {
                    Tok::Str(s) => {
                        self.bump();
                        values.push(s);
                    }
                    Tok::Ident { text, .. } => {
                        self.bump();
                        let m = members.iter().find(|m| m.name == text).ok_or_else(|| SyntaxError {
                            line,
                            col,
                            msg: format!("{text}: not a member of {fname}'s enum (write a stored value as a string)"),
                        })?;
                        values.push(m.value.clone());
                    }
                    _ => return self.expected("a case: an enum member or a value string"),
                }
                if !self.eat_p(",") {
                    break;
                }
            }
            self.p("{")?;
            let mut fields = vec![];
            while !self.eat_p("}") {
                match self.peek() {
                    Tok::Int(_) => {
                        let at = self.here();
                        let f = self.field()?;
                        self.spans.insert(format!("field/{path}/{}", f.name), at);
                        fields.push(f)
                    }
                    _ => return self.expected("a field of the case or '}'"),
                }
            }
            cases.push(Case { values, fields });
        }
        Ok(Variant { discriminator, cases })
    }

    fn aggregate(&mut self) -> Res<Aggregate> {
        let at = self.here();
        let name = self.name("the aggregate's name")?;
        self.mark(format!("aggregate/{name}"), at);
        self.mark(format!("node/{name}"), at);
        let root = if self.eat_word("root") { self.name("the root type's name")? } else { name.clone() };
        self.p("{")?;
        let mut a = Aggregate { name, root: NodeType::new(&root), placement: None, partition: None, residency: None, history: None, subject: None, ims: None };
        let mut root = std::mem::replace(&mut a.root, NodeType::new(""));
        let path = a.name.clone();
        self.node_body(&mut root, &path, Some(&mut a))?;
        a.root = root;
        Ok(a)
    }

    fn index(&mut self) -> Res<Index> {
        let at = self.here();
        let name = self.name("the index name")?;
        self.mark(format!("index/{name}"), at);
        let vector = self.eat_word("vector");
        self.word("on")?;
        let on = self.type_path()?;
        self.p("(")?;
        let mut parts = vec![];
        let mut pii = vec![];
        loop {
            let field = self.name("an indexed field")?;
            if vector && self.eat_word("pii") {
                pii.push(field.clone());
            }
            parts.push(IndexPart { field, desc: !vector && self.eat_word("desc") });
            if !self.eat_p(",") {
                break;
            }
        }
        self.p(")")?;
        let mut i = Index { name, on, parts, unique: false, asynchronous: vector, vector: None, ims: None };
        if vector {
            let embedder = if self.eat_word("using") {
                Some(if matches!(self.peek(), Tok::Str(_)) { self.string("an embedder model id")? } else { self.name("an embedder model id")? })
            } else {
                None
            };
            i.vector = Some(VectorIndex { embedder, pii });
            return Ok(i);
        }
        loop {
            if self.eat_word("unique") {
                i.unique = true;
            } else if self.eat_word("async") {
                i.asynchronous = true;
            } else if self.eat_word("ims") {
                i.ims = Some(self.json()?);
            } else {
                break;
            }
        }
        Ok(i)
    }

    fn row_value(&mut self) -> Res<String> {
        match self.peek().clone() {
            Tok::Str(s) => {
                self.bump();
                Ok(s)
            }
            Tok::User(u) => {
                self.bump();
                Ok(format!("$user.{u}"))
            }
            _ => self.expected("a value (a string or $user.<attribute>)"),
        }
    }

    fn grant(&mut self, verb: Verb, propose: bool) -> Res<Grant> {
        let mut g = match verb {
            Verb::Lookup => {
                let ix = self.name("an index name")?;
                self.p("->")?;
                let mut g = Grant::new(verb, &ix);
                g.target = Some(self.name("the aggregate the index leads to")?);
                g
            }
            _ => Grant::new(verb, &self.grant_path()?),
        };
        g.propose = propose;
        loop {
            if self.eat_word("fields") {
                g.fields = Some(self.names_in_parens("a field name")?);
            } else if self.eat_word("except") {
                loop {
                    let (p, f) = self.field_ref()?;
                    g.except.push(format!("{p}.{f}"));
                    if !self.eat_p(",") {
                        break;
                    }
                }
            } else if self.eat_word("by") {
                g.by = Some(self.name("a field (or text for search)")?);
            } else if self.eat_word("limit") {
                g.limit = Some(self.int("a limit")?);
            } else if self.eat_word("budget") {
                g.budget = Some(self.int("a token budget")?);
                self.word("tokens")?;
            } else if self.eat_word("scan") {
                g.scan = true;
            } else {
                break;
            }
        }
        if verb == Verb::Range && g.by.is_none() {
            return self.err("range needs by <field>");
        }
        Ok(g)
    }

    fn profile(&mut self) -> Res<Profile> {
        let at = self.here();
        let name = self.name("the profile's name")?;
        self.mark(format!("profile/{name}"), at);
        self.word("for")?;
        let kind = PrincipalKind::from_word(&self.choice(&["service", "agent", "program"])?).unwrap();
        let id = self.string("the service, agent or program name (a string)")?;
        let mut p = Profile::new(&name, kind, &id);
        self.p("{")?;
        let mut consistency_set = false;
        while !self.eat_p("}") {
            let (line, col) = self.here();
            let propose = self.eat_word("propose");
            let w = match self.peek().clone() {
                Tok::Ident { text, quoted: false } => text,
                _ => return self.expected("a profile statement or '}'"),
            };
            if let Some(v) = Verb::from_word(&w) {
                self.bump();
                if propose && !v.writes() {
                    return Err(SyntaxError { line, col, msg: format!("propose {w}: only update, insert and delete are proposed") });
                }
                let g = self.grant(v, propose)?;
                self.mark(format!("grant/{name}/{}", p.grants.len()), (line, col));
                p.grants.push(g);
                continue;
            }
            if propose {
                return self.expected("update, insert or delete after propose");
            }
            self.bump();
            match w.as_str() {
                "identity" => {
                    let kind = self.name("an identity kind (oidc, spiffe, ...)")?;
                    let attr = self.name("the identity attribute (client, id, ...)")?;
                    let value = self.string("the identity value (a string)")?;
                    p.identities.push(IdentityBinding { kind, attr, value });
                }
                "mode" => p.observe = self.choice(&["enforce", "observe"])? == "observe",
                "consistency" => {
                    if consistency_set {
                        return Err(SyntaxError { line, col, msg: "a second consistency statement".into() });
                    }
                    consistency_set = true;
                    let level = match self.choice(&["strong", "follower"])?.as_str() {
                        "strong" => Level::Strong,
                        _ => {
                            let max_lag_ms = if self.eat_word("max_lag") {
                                let d = self.duration()?;
                                Some(duration_ms(&d).unwrap())
                            } else {
                                None
                            };
                            Level::Follower { max_lag_ms }
                        }
                    };
                    let mut as_of = false;
                    if self.eat_p(",") {
                        self.word("as_of")?;
                        self.word("allowed")?;
                        as_of = true;
                    }
                    p.consistency = Consistency { level, as_of };
                }
                "txn" => {
                    self.word("scope")?;
                    p.cross_aggregate = self.choice(&["aggregate", "cross"])? == "cross";
                    if p.cross_aggregate {
                        if self.eat_word("max") {
                            let n = self.int("the most records one transaction writes")?;
                            if !(2..=u32::MAX as u64).contains(&n) {
                                return Err(SyntaxError {
                                    line,
                                    col,
                                    msg: format!("txn scope cross max {n} records: at least 2 (one record is txn scope aggregate)"),
                                });
                            }
                            self.word("records")?;
                            p.txn_max_records = Some(n as u32);
                        }
                        if self.eat_word("on") {
                            p.txn_on = self.names_in_parens("an aggregate")?;
                        }
                    }
                }
                "purpose" => p.purpose = Some(self.string("the purpose (a string)")?),
                "rows" => {
                    self.mark(format!("rows/{name}/{}", p.rows.len()), (line, col));
                    let on = self.type_path()?;
                    if self.eat_word("all") {
                        p.rows.push(Rows { on, cond: None });
                    } else {
                        self.word("where")?;
                        let field = self.name("a field")?;
                        let op = if self.eat_p("=") {
                            RowOp::Eq
                        } else if self.eat_p("!=") {
                            RowOp::Ne
                        } else if self.eat_word("in") {
                            RowOp::In
                        } else {
                            return self.expected("'=', '!=' or 'in'");
                        };
                        let values = if self.eat_p("(") {
                            let mut v = vec![self.row_value()?];
                            while self.eat_p(",") {
                                v.push(self.row_value()?);
                            }
                            self.p(")")?;
                            v
                        } else {
                            vec![self.row_value()?]
                        };
                        p.rows.push(Rows { on, cond: Some(RowCond { field, op, values }) });
                    }
                }
                "mask" => {
                    self.mark(format!("mask/{name}/{}", p.masks.len()), (line, col));
                    let (on, field) = self.field_ref()?;
                    let how = match self.choice(&["redact", "token", "partial"])?.as_str() {
                        "redact" => MaskHow::Redact,
                        "token" => MaskHow::Token,
                        _ => {
                            self.p("(")?;
                            let n = self.int("how many characters to show")?;
                            let n = u32::try_from(n).or_else(|_| self.err("too large"))?;
                            let fixed = self.eat_p(",");
                            if fixed {
                                self.word("fixed")?;
                            }
                            self.p(")")?;
                            if fixed { MaskHow::PartialFixed(n) } else { MaskHow::Partial(n) }
                        }
                    };
                    p.masks.push(Mask { on, field, how });
                }
                "pii" => {
                    self.word("masked")?;
                    if self.eat_word("on") {
                        p.pii_masked.push(self.name("an aggregate")?);
                        while self.eat_p(",") {
                            p.pii_masked.push(self.name("an aggregate")?);
                        }
                    } else {
                        p.pii_masked.push("*".into());
                    }
                }
                "approve" => {
                    self.word("proposals")?;
                    self.word("of")?;
                    p.approves.push(self.name("a profile")?);
                    while self.eat_p(",") {
                        p.approves.push(self.name("a profile")?);
                    }
                }
                "quota" => {
                    let calls = self.int("a number of calls")?;
                    self.word("calls")?;
                    self.p("/")?;
                    let per = self.choice(&["s", "min", "h"])?;
                    p.quota = Some(Quota { calls, per });
                }
                "ims" => p.ims = Some(self.json()?),
                other => {
                    return Err(SyntaxError {
                        line,
                        col,
                        msg: format!(
                            "unknown profile statement {other:?} (identity, mode, consistency, txn scope, purpose, rows, mask, pii masked, approve proposals, quota, ims, or a grant: get, list, range, update, insert, delete, lookup, search, watch, propose)"
                        ),
                    });
                }
            }
        }
        Ok(p)
    }
}

/// Parse `.olv` text (syntax only; [`crate::load`] also checks the result).
pub fn parse(src: &str) -> Result<Schema, SyntaxError> {
    parse_spans(src).map(|x| x.0)
}

/// Parse `.olv` text and say where each element was declared.
pub fn parse_spans(src: &str) -> Result<(Schema, Spans), SyntaxError> {
    let mut p = P { t: lex(src)?, i: 0, spans: Spans::new() };
    let mut sc = Schema { name: String::new(), version: 1, aggregates: vec![], indexes: vec![], profiles: vec![] };
    if p.eat_word("schema") {
        sc.name = p.name("the schema's name")?;
        p.word("version")?;
        let v = p.int("a version number")?;
        sc.version = i64::try_from(v).or_else(|_| p.err("version too large"))?;
    }
    loop {
        let (line, col) = p.here();
        let dup = |what: &str, n: &str| SyntaxError { line, col, msg: format!("{what} {n} is declared twice") };
        match p.peek().clone() {
            Tok::Eof => break,
            Tok::Ident { text, quoted: false } if text == "aggregate" || text == "database" => {
                p.bump();
                let a = p.aggregate()?;
                if sc.aggregate(&a.name).is_some() {
                    return Err(dup("aggregate", &a.name));
                }
                sc.aggregates.push(a);
            }
            Tok::Ident { text, quoted: false } if text == "index" => {
                p.bump();
                let i = p.index()?;
                if sc.index(&i.name).is_some() {
                    return Err(dup("index", &i.name));
                }
                sc.indexes.push(i);
            }
            Tok::Ident { text, quoted: false } if text == "profile" || text == "psb" => {
                p.bump();
                let pr = p.profile()?;
                if sc.profile(&pr.name).is_some() {
                    return Err(dup("profile", &pr.name));
                }
                sc.profiles.push(pr);
            }
            Tok::Ident { text, quoted: false } if text == "schema" => return p.err("the schema line must come first"),
            _ => return p.expected("aggregate, index or profile"),
        }
    }
    Ok((sc, p.spans))
}
