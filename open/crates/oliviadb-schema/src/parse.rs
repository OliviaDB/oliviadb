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
/// The deepest nesting of child blocks (the node types an aggregate holds).
const MAX_DEPTH: usize = 254;

pub type Spans = std::collections::HashMap<String, (usize, usize)>;

struct P {
    t: Vec<Token>,
    i: usize,
    spans: Spans,
    /// How many child blocks are open: the parser recurses once per block.
    depth: usize,
    /// `placement` was read on the field just parsed (see `Self::field`).
    placed: bool,
    /// The `ref` fields of child types declared `placement`: (type path, field, position). The reverse index
    /// of each is added when the schema has been read.
    placements: Vec<(String, String, (usize, usize))>,
    /// How many fields were written without a number.
    unnumbered: u32,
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
        // A word before a colon is the name of the next field, not an option of this one.
        if self.is_word(w) && !self.field_ahead() {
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

    /// Whether a field written without a number begins here: a name and a colon.
    fn field_ahead(&self) -> bool {
        matches!(self.peek(), Tok::Ident { .. }) && self.t.get(self.i + 1).is_some_and(|t| matches!(t.tok, Tok::P(":")))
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

    /// `view NAME { from A/B  column = [../]name, ... }`.
    fn view(&mut self) -> Res<ViewDef> {
        let name = self.name("a view name")?;
        self.p("{")?;
        self.word("from")?;
        let from = self.type_path()?;
        let mut columns = vec![];
        while !self.eat_p("}") {
            let column = self.name("a column name")?;
            self.p("=")?;
            let mut source = String::new();
            while self.eat_p(".") {
                self.p(".")?;
                self.p("/")?;
                source.push_str("../");
            }
            source.push_str(&self.name("a field or key part")?);
            columns.push((column, source));
            self.eat_p(",");
        }
        Ok(ViewDef { name, from, columns })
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
                // Last: the subtree. Before a type name: the levels down to it (4.18).
                s.push_str("**");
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
                let chars = self.eat_word("chars");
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
                Type::String { len, collation, chars }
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
                    return Err(SyntaxError { line, col, msg: format!("decimal({pr},{sc}): precision 1 to 63, scale at most the precision") });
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
                let by = if self.eat_word("by") { Some(self.name("an index name")?) } else { None };
                let (on_delete, on_erase) = self.ref_rules()?;
                Type::Ref { target, on_delete, on_erase, by }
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

    /// `on delete restrict|cascade|keep` and `on erase keep|cascade`, in either order.
    fn ref_rules(&mut self) -> Res<(OnDelete, OnErase)> {
        let mut del = None;
        let mut era = None;
        while self.eat_word("on") {
            if self.eat_word("delete") {
                if del.is_some() {
                    return self.err("`on delete` given twice");
                }
                let w = self.choice(&["restrict", "cascade", "keep"])?;
                del = OnDelete::from_word(&w);
            } else if self.eat_word("erase") {
                if era.is_some() {
                    return self.err("`on erase` given twice");
                }
                if self.is_word("seal") {
                    return self.err(
                        "`on erase seal` is not supported: no per-record subject key exists to seal the referring node's fields with; use `on erase cascade` (the referring nodes are erased with the subject) or `on erase keep`",
                    );
                }
                let w = self.choice(&["keep", "cascade"])?;
                era = OnErase::from_word(&w);
            } else {
                return self.expected("'delete' or 'erase'");
            }
        }
        Ok((del.unwrap_or(OnDelete::Restrict), era.unwrap_or_default()))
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
        let auto = if self.eat_word("auto") {
            self.word("per_parent")?;
            true
        } else {
            false
        };
        Ok(KeyPart { name, ty, desc, auto })
    }

    fn field(&mut self) -> Res<Field> {
        let (number, pin) = if matches!(self.peek(), Tok::Int(_)) {
            let n = self.int("a field number")?;
            let number = u32::try_from(n).ok().filter(|n| *n < crate::numbers::PENDING);
            let Some(number) = number else { return self.err(format!("field number {n} is too large")) };
            if number == 0 {
                return self.err("field numbers start at 1");
            }
            (number, Pin::Written)
        } else {
            self.unnumbered += 1;
            (crate::numbers::PENDING + self.unnumbered, Pin::Free)
        };
        let name = self.name("a field name")?;
        self.p(":")?;
        let ty = self.ty()?;
        let mut f = Field {
            number,
            pin,
            renamed_from: vec![],
            former: vec![],
            name,
            ty,
            optional: false,
            backfill: None,
            auto_time: false,
            acyclic: false,
            pii: None,
            label: None,
            description: None,
            ims: None,
        };
        loop {
            if self.eat_word("optional") {
                f.optional = true;
            } else if self.eat_word("renamed") {
                self.word("from")?;
                f.renamed_from.push(self.name("the field's former name")?);
            } else if self.eat_word("auto") {
                self.word("commit_time")?;
                f.auto_time = true;
            } else if self.eat_word("acyclic") {
                f.acyclic = true;
            } else if self.eat_word("backfill") {
                f.backfill = Some(self.string("a backfill value in its text form")?);
            } else if self.eat_word("pii") {
                f.pii = Some(if self.eat_p("(") {
                    let c = self.name("a personal-data class")?;
                    self.p(")")?;
                    c
                } else {
                    "personal".into()
                });
            } else if self.eat_word("placement") {
                self.placed = true;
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
        while !self.eat_p("}") {
            if !self.field_ahead() && matches!(self.peek(), Tok::Ident { text, quoted: false } if text == "child") {
                let (line, col) = self.here();
                self.bump();
                let c = self.child(path, (line, col))?;
                if n.children.iter().any(|x| x.name == c.name) {
                    return Err(SyntaxError { line, col, msg: format!("{}: a second child type of this name", c.name) });
                }
                n.children.push(c);
            } else {
                self.node_item(n, path, &mut agg, &mut twins_set)?;
            }
        }
        if n.key.is_empty() {
            n.key_format = 1;
        }
        Ok(())
    }

    /// One declaration of a type body other than `child`. Kept apart from `node_body` so that the
    /// frames of the recursion through nested child types stay small (a debug build gives this
    /// function a large frame; issue 136).
    #[inline(never)]
    fn node_item(&mut self, n: &mut NodeType, path: &str, agg: &mut Option<&mut Aggregate>, twins_set: &mut bool) -> Res<()> {
        {
            let (line, col) = self.here();
            let at = |msg: String| SyntaxError { line, col, msg };
            let next = if self.field_ahead() { Tok::Int(0) } else { self.peek().clone() };
            match next {
                Tok::Int(_) => {
                    let f = self.field()?;
                    if std::mem::take(&mut self.placed) {
                        if agg.is_some() || !matches!(f.ty, Type::Ref { .. }) {
                            return Err(at(format!(
                                "{}: `placement` goes on a `ref` field of a child type: it says that the child places the referenced record in this hierarchy",
                                f.name
                            )));
                        }
                        self.placements.push((path.to_string(), f.name.clone(), (line, col)));
                    }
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
                        *twins_set = true;
                    }
                    "ordered" if agg.is_some() => {
                        self.bump();
                        if *twins_set {
                            return Err(at("ordered: the root already has a key".into()));
                        }
                        n.twins = Twins::Ordered;
                    }
                    "variant" => {
                        self.bump();
                        let v = self.variant(n, path)?;
                        n.variants.push(v);
                    }
                    "ref" => {
                        let (rline, rcol) = (line, col);
                        self.bump();
                        let name = self.name("the relationship's name")?;
                        self.spans.insert(format!("ref/{path}/{name}"), (rline, rcol));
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
                    kind @ ("check" | "condition") => {
                        let conditional = kind == "condition";
                        self.bump();
                        let (cl, cc) = self.here();
                        let name = self.name("a rule name")?;
                        self.p(":")?;
                        // A field called `after` is written in backquotes (spec/schema.md 4.22).
                        let after = conditional && matches!(&self.t[self.i].tok, Tok::Ident { text, quoted: false } if text == "after");
                        if after {
                            self.bump();
                        }
                        // The rule runs to the end of its line, further when the line ends inside
                        // parentheses or with an operator (spec/schema.md 4.13), and stops at a `}`.
                        let start = self.i;
                        let mut end = start;
                        let mut depth = 0i32;
                        while !matches!(self.t[end].tok, Tok::Eof) {
                            let t = &self.t[end];
                            if depth == 0 && matches!(t.tok, Tok::P("}")) {
                                break;
                            }
                            if end > start && depth == 0 && t.line != self.t[end - 1].line && !continues(&self.t[end - 1].tok) {
                                break;
                            }
                            match t.tok {
                                Tok::P("(") => depth += 1,
                                Tok::P(")") => depth -= 1,
                                _ => {}
                            }
                            end += 1;
                        }
                        let mut toks: Vec<Token> = self.t[start..end].to_vec();
                        let last = self.t[end.min(self.t.len() - 1)].clone();
                        toks.push(Token { tok: Tok::Eof, line: last.line, col: last.col });
                        let word = if conditional { "condition" } else { "check" };
                        let expr = crate::rule::parse_tokens(&toks).map_err(|m| SyntaxError { line: cl, col: cc, msg: format!("{word} {name}: {m}") })?;
                        self.i = end;
                        self.spans.insert(format!("{word}/{path}/{name}"), (cl, cc));
                        if conditional {
                            n.conditions.push(Condition { name, expr: expr.text(), after });
                        } else {
                            n.checks.push(Check { name, expr: expr.text() });
                        }
                    }
                    "removed" => {
                        self.bump();
                        n.removed.push(self.name("the removed field's name")?);
                    }
                    "owned" if agg.is_none() => {
                        self.bump();
                        if n.owned.is_some() {
                            return Err(at("a second owned on one type".to_string()));
                        }
                        n.owned = Some(self.string("the reason a child belongs to its parent")?);
                    }
                    "expires" => {
                        self.bump();
                        if n.expires.is_some() {
                            return Err(at("a second expires on one type".to_string()));
                        }
                        n.expires = Some(if self.eat_word("at") {
                            Expiry { field: self.name("a timestamp field")?, after: None }
                        } else {
                            let d = self.duration()?;
                            self.word("after")?;
                            Expiry { field: self.name("a timestamp field")?, after: Some(d) }
                        });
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
                    "group" => {
                        self.bump();
                        if n.group.is_some() {
                            return Err(at("a second group on one type".to_string()));
                        }
                        n.group = Some(self.name("a group name")?);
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
                        if agg.as_ref().unwrap().history.is_some() {
                            return self.err("history is declared twice in this aggregate");
                        }
                        let d = self.duration()?;
                        agg.as_mut().unwrap().history = Some(d);
                    }
                    "subject" if agg.is_some() => {
                        self.bump();
                        let s = self.name("the subject field")?;
                        agg.as_mut().unwrap().subject = Some(s);
                    }
                    _ => return self.expected("a field (name: type), child, variant, ref, tier, expires, check, listing index, code, ims or '}'"),
                },
                _ => return self.expected("a field (name: type), child, variant, ref, tier, expires, check, listing index, code, ims or '}'"),
            }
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
            // A keyed child that says neither `unique` nor `duplicate` is unique, as a root is
            // (issue 247; before 0.6.0 it was `duplicate`).
            n.twins = Twins::Unique;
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
        // An aggregate holds at most 254 node types (`oliviadb_core::schema::Schema::new`), and
        // so nests at most that deep: refuse before recursing further (issue 136).
        if self.depth >= MAX_DEPTH {
            return self.err(format!("child types nested more than {MAX_DEPTH} deep (an aggregate holds at most {MAX_DEPTH} node types)"));
        }
        self.depth += 1;
        let r = self.node_body(&mut n, &path, None);
        self.depth -= 1;
        r?;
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
                        // Where each value of a case is written: a value in two cases is
                        // reported at the second (the last one written wins the entry).
                        self.spans.insert(format!("case/{path}/{s}"), (line, col));
                        values.push(s);
                    }
                    Tok::Ident { text, .. } => {
                        self.bump();
                        let m = members.iter().find(|m| m.name == text).ok_or_else(|| SyntaxError {
                            line,
                            col,
                            msg: format!("{text}: not a member of {fname}'s enum (write a stored value as a string)"),
                        })?;
                        self.spans.insert(format!("case/{path}/{}", m.value), (line, col));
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
                match if self.field_ahead() { &Tok::Int(0) } else { self.peek() } {
                    Tok::Int(_) => {
                        let at = self.here();
                        let f = self.field()?;
                        if std::mem::take(&mut self.placed) {
                            return Err(SyntaxError { line: at.0, col: at.1, msg: format!("{}: `placement` is not allowed in a case", f.name) });
                        }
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
        let text = !vector && self.eat_word("text");
        let embeds = vector || text;
        self.word("on")?;
        let on = self.type_path()?;
        self.p("(")?;
        let mut parts = vec![];
        let mut pii = vec![];
        loop {
            let mut field = self.name("an indexed field")?;
            let mut func = None;
            // An expression part: `lower(email)`, `prefix(name, 3)` (spec/schema.md 3).
            if !embeds && self.eat_p("(") {
                let fname = field;
                field = self.name("the field the function takes")?;
                let arg = if self.eat_p(",") { Some(u32::try_from(self.int("a length")?).or_else(|_| self.err("a length above 255"))?) } else { None };
                self.p(")")?;
                func = Some(match crate::ir::IdxFn::from_name(&fname, arg) {
                    Ok(f) => f,
                    Err(e) => return self.err(e),
                });
            }
            if embeds && self.eat_word("pii") {
                pii.push(field.clone());
            }
            parts.push(IndexPart { field, desc: !embeds && self.eat_word("desc"), func });
            if !self.eat_p(",") {
                break;
            }
        }
        self.p(")")?;
        let mut i = Index { name, on, parts, unique: false, asynchronous: embeds, vector: None, text: None, ims: None, cond: None };
        if text {
            let language = if self.eat_word("language") { self.name("a language (en or none)")? } else { "en".to_string() };
            i.text = Some(TextIndex { language, pii });
            return Ok(i);
        }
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
            if self.eat_word("where") {
                if i.cond.is_some() {
                    return self.err("a second where condition on one index");
                }
                i.cond = Some(self.index_cond()?);
            } else if self.eat_word("unique") {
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

    fn index_literal(&mut self) -> Res<String> {
        match self.peek().clone() {
            Tok::Str(s) => {
                self.bump();
                Ok(s)
            }
            // `true`, `false` or an enum member.
            Tok::Ident { text, quoted: false } => {
                self.bump();
                Ok(text)
            }
            _ => {
                let n = self.int("a value (a string, a whole number, true, false or an enum member)")?;
                Ok(n.to_string())
            }
        }
    }

    fn index_cond(&mut self) -> Res<IndexCond> {
        let field = self.name("a field")?;
        if self.eat_word("is") {
            self.word("present")?;
            return Ok(IndexCond { field, op: IndexOp::Present, values: vec![] });
        }
        let op = if self.eat_p("=") {
            IndexOp::Eq
        } else if self.eat_p("!=") {
            IndexOp::Ne
        } else if self.eat_word("in") {
            IndexOp::In
        } else {
            return self.expected("'=', '!=', 'in' or 'is present'");
        };
        let mut values = vec![];
        if op == IndexOp::In {
            self.p("(")?;
            values.push(self.index_literal()?);
            while self.eat_p(",") {
                values.push(self.index_literal()?);
            }
            self.p(")")?;
        } else {
            values.push(self.index_literal()?);
        }
        Ok(IndexCond { field, op, values })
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
        let mut txn_seen = false;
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
                    if txn_seen {
                        return self.err(format!("profile {name}: txn scope is declared twice"));
                    }
                    txn_seen = true;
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
                "idempotency" => {
                    if p.idempotency.is_some() {
                        return self.err(format!("profile {name}: idempotency is declared twice"));
                    }
                    self.word("keep")?;
                    p.idempotency = Some(self.duration()?);
                }
                "rows" => {
                    self.mark(format!("rows/{name}/{}", p.rows.len()), (line, col));
                    let on = self.type_path()?;
                    if self.eat_word("all") {
                        p.rows.push(Rows { on, cond: None, via: None });
                    } else if self.eat_word("via") {
                        let field = self.name("a reference field")?;
                        p.rows.push(Rows { on, cond: None, via: Some(field) });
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
                        p.rows.push(Rows { on, cond: Some(RowCond { field, op, values }), via: None });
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
                            "unknown profile statement {other:?} (identity, mode, consistency, txn scope, purpose, idempotency, rows, mask, pii masked, approve proposals, quota, ims, or a grant: get, list, range, update, insert, delete, lookup, search, watch, propose)"
                        ),
                    });
                }
            }
        }
        // No `txn scope` line: a service whose direct writes reach several aggregates is
        // given `cross` (spec/schema.md 6.2); `txn scope aggregate` keeps it to one.
        if !txn_seen && p.kind == PrincipalKind::Service {
            let roots: std::collections::BTreeSet<&str> =
                p.grants.iter().filter(|g| g.verb.writes() && !g.propose).filter_map(|g| g.path.split('/').next()).collect();
            if roots.len() > 1 {
                p.cross_aggregate = true;
                p.txn_inferred = true;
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
    let mut p = P { t: lex(src)?, i: 0, spans: Spans::new(), depth: 0, placed: false, placements: vec![], unnumbered: 0 };
    let mut sc = Schema { name: String::new(), version: 1, aggregates: vec![], indexes: vec![], profiles: vec![], views: vec![] };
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
            Tok::Ident { text, quoted: false } if text == "view" => {
                p.bump();
                let v = p.view()?;
                if sc.views.iter().any(|x| x.name == v.name) {
                    return Err(dup("view", &v.name));
                }
                sc.views.push(v);
            }
            _ => return p.expected("aggregate, index, view or profile"),
        }
    }
    // A `placement` field declares the reverse index that finds every place a record is referred to from:
    // `index Family_Child_person on Family/Child(person)`, the name from the type path and the field.
    for (path, field, (line, col)) in std::mem::take(&mut p.placements) {
        let name = format!("{}_{field}", path.replace('/', "_"));
        if sc.index(&name).is_some() {
            return Err(SyntaxError { line, col, msg: format!("{field}: the index {name} that `placement` adds is declared by hand too: remove one of them") });
        }
        let i = Index {
            name: name.clone(),
            on: path,
            parts: vec![IndexPart { field, desc: false, func: None }],
            unique: false,
            asynchronous: false,
            vector: None,
            text: None,
            ims: None,
            cond: None,
        };
        p.spans.insert(format!("index/{name}"), (line, col));
        sc.indexes.push(i);
    }
    Ok((sc, p.spans))
}

/// Whether a rule goes on to the next line after this token (spec/schema.md 4.13).
fn continues(t: &Tok) -> bool {
    match t {
        Tok::P(p) => matches!(*p, "+" | "-" | "*" | "=" | "!=" | "<" | "<=" | ">" | ">=" | "," | "("),
        Tok::Ident { text, quoted: false } => matches!(text.as_str(), "and" | "or" | "not" | "implies" | "is"),
        _ => false,
    }
}
