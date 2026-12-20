// SPDX-License-Identifier: Apache-2.0
//! Write-time matching of entity names (OliviaDB/oliviadb#424).
//!
//! `name_match(a, b)` answers how sure the rules below are that two surface forms name the same
//! entity: 0 when they do not, else a score in (0, 1]. `remember` merges a new name into an
//! existing entity when the score reaches `Config::match_threshold` and exactly one entity
//! does; 1.0 turns the matching off (only case, spacing and punctuation are folded, as before).
//!
//! | rule | score |
//! |---|---|
//! | the same words after folding marks, dropping a title (Dr, Prof, Mr, Ms...) and a trailing company form (Corp, Inc, Ltd, LLC...), or after "Family, Given" is turned round | 0.98 |
//! | a nickname of the same given name (a table of common English short forms) | 0.95 |
//! | an initial for a given name (`J.` for `John`) | 0.90 |
//! | two adjacent letters swapped in a word of five letters or more | 0.80 |
//!
//! The swap scores below the default `match_threshold` (0.85) on purpose: two letters swapped
//! often make another real name (Elisa and Elias, Kristen and Kirsten, Brian and Brain), so
//! the rule joins only where an operator lowers the threshold to 0.80 or less (#601).
//!
//! Titles that name different people do not fold away: Mr and Sir are men, Mrs, Ms, Miss and
//! Dame are women, so `Mr. John Smith` and `Mrs. John Smith` are two names (#602); Dr, Prof and
//! Mx say nothing, and a title against no title still matches.
//!
//! A short form stands for every given name it is common for (Ted: Edward, Theodore; Sam:
//! Samuel, Samantha), so it matches each of them, and two entities that both match make the
//! name ambiguous (#603).
//!
//! At most one word of a name may differ from the other's by a rule other than the first, and
//! only names of two words or more are matched by the lower rules; a generational suffix
//! (Jr, Sr, II, III, IV) is a word of the name, so `John Smith Jr` and `John Smith Sr` stay two
//! people. A word with a digit is matched only as the same word. The rules are written from common usage, not from any list of another product.

const TITLES: &[&str] = &["dr", "prof", "professor", "mr", "mrs", "ms", "mx", "miss", "sir", "dame"];
const FORMS: &[&str] = &["corp", "corporation", "inc", "incorporated", "ltd", "limited", "llc", "gmbh", "co", "company", "plc", "ag", "sa"];

/// Short forms and the given name they stand for.
const NICKNAMES: &[(&str, &str)] = &[
    ("bob", "robert"),
    ("rob", "robert"),
    ("bobby", "robert"),
    ("bill", "william"),
    ("will", "william"),
    ("billy", "william"),
    ("liz", "elizabeth"),
    ("beth", "elizabeth"),
    ("betty", "elizabeth"),
    ("dick", "richard"),
    ("rick", "richard"),
    ("peggy", "margaret"),
    ("meg", "margaret"),
    ("maggie", "margaret"),
    ("jim", "james"),
    ("jimmy", "james"),
    ("kate", "katherine"),
    ("kathy", "katherine"),
    ("katie", "katherine"),
    ("alex", "alexander"),
    ("alex", "alexandra"),
    ("tom", "thomas"),
    ("tommy", "thomas"),
    ("ted", "edward"),
    ("ted", "theodore"),
    ("ed", "edward"),
    ("eddie", "edward"),
    ("mike", "michael"),
    ("dave", "david"),
    ("joe", "joseph"),
    ("jack", "john"),
    ("johnny", "john"),
    ("steve", "stephen"),
    ("chris", "christopher"),
    ("nick", "nicholas"),
    ("sam", "samuel"),
    ("sam", "samantha"),
    ("tony", "anthony"),
    ("andy", "andrew"),
    ("dan", "daniel"),
    ("matt", "matthew"),
    ("pat", "patrick"),
    ("pat", "patricia"),
    ("sue", "susan"),
    ("jen", "jennifer"),
];

fn fold(c: char) -> char {
    match c {
        'à' | 'á' | 'â' | 'ã' | 'ä' | 'å' | 'ā' | 'ă' | 'ą' => 'a',
        'ç' | 'ć' | 'č' => 'c',
        'ď' | 'đ' => 'd',
        'è' | 'é' | 'ê' | 'ë' | 'ē' | 'ė' | 'ę' | 'ě' => 'e',
        'ì' | 'í' | 'î' | 'ï' | 'ī' | 'į' | 'ı' => 'i',
        'ł' | 'ĺ' | 'ľ' => 'l',
        'ñ' | 'ń' | 'ň' => 'n',
        'ò' | 'ó' | 'ô' | 'õ' | 'ö' | 'ø' | 'ō' | 'ő' => 'o',
        'ŕ' | 'ř' => 'r',
        'ś' | 'š' | 'ş' => 's',
        'ť' | 'ţ' => 't',
        'ù' | 'ú' | 'û' | 'ü' | 'ū' | 'ů' | 'ű' => 'u',
        'ý' | 'ÿ' => 'y',
        'ź' | 'ż' | 'ž' => 'z',
        // Vietnamese: the Latin letters with a horn and the Latin Extended Additional block U+1EA0..U+1EF9 (a vowel
        // with one or two marks, `ễ` of `Nguyễn`); the lower-case letters are the odd code points there.
        'ĩ' => 'i',
        'ũ' | 'ư' => 'u',
        'ơ' => 'o',
        '\u{1EA1}'..='\u{1EB7}' => 'a',
        '\u{1EB9}'..='\u{1EC7}' => 'e',
        '\u{1EC9}' | '\u{1ECB}' => 'i',
        '\u{1ECD}'..='\u{1EE3}' => 'o',
        '\u{1EE5}'..='\u{1EF1}' => 'u',
        '\u{1EF3}'..='\u{1EF9}' => 'y',
        c => c,
    }
}

fn words_of(s: &str) -> Vec<String> {
    let mut out = vec![];
    let mut cur = String::new();
    for c in s.chars().flat_map(char::to_lowercase) {
        if ('\u{300}'..='\u{36f}').contains(&c) {
            // A combining mark (a name typed as base letter and mark): it belongs to the letter before it.
            continue;
        } else if c.is_alphanumeric() {
            cur.push(fold(c));
        } else if c == '\'' || c == '’' {
            continue;
        } else if !cur.is_empty() {
            out.push(std::mem::take(&mut cur));
        }
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    join_dotted_form(&mut out);
    out
}

/// A company form written with its letters apart (`L.L.C.`, `S.A.`) is one word at the end of a name: the trailing
/// run of single letters whose letters together are a company form becomes that form.
fn join_dotted_form(w: &mut Vec<String>) {
    for k in [3usize, 2] {
        if w.len() > k && w[w.len() - k..].iter().all(|x| x.chars().count() == 1) {
            let joined: String = w[w.len() - k..].concat();
            if FORMS.contains(&joined.as_str()) {
                w.truncate(w.len() - k);
                w.push(joined);
                return;
            }
        }
    }
}

/// The words of a name with a title and a trailing company form dropped and "Family, Given"
/// turned round, and the words as they were spelled (marks folded) without those steps.
fn canon(name: &str) -> Vec<String> {
    // A comma that is not before a company form separates the family name from the rest.
    let mut parts: Vec<&str> = name.split(',').collect();
    if parts.len() == 2 && words_of(parts[1]).iter().all(|w| FORMS.contains(&w.as_str())) {
        parts.truncate(1);
    }
    let mut w: Vec<String> = if parts.len() == 2 {
        let (fam, given) = (words_of(parts[0]), words_of(parts[1]));
        given.into_iter().chain(fam).collect()
    } else {
        words_of(&parts.join(" "))
    };
    while w.len() > 1 && TITLES.contains(&w[0].as_str()) {
        w.remove(0);
    }
    while w.len() > 1 && FORMS.contains(&w[w.len() - 1].as_str()) {
        w.pop();
    }
    w
}

/// The given names a word stands for: those the nickname table lists for it, else the word.
fn givens(w: &str) -> Vec<&str> {
    let v: Vec<&str> = NICKNAMES.iter().filter(|(n, _)| *n == w).map(|(_, g)| *g).collect();
    if v.is_empty() { vec![w] } else { v }
}

/// Whether two words are one given name or short forms of one.
fn same_given(p: &str, q: &str) -> bool {
    let (a, b) = (givens(p), givens(q));
    a.iter().any(|x| b.contains(x))
}

/// The sex a title implies: `Some(true)` a man, `Some(false)` a woman, none when the name has
/// no such title (Dr, Prof and Mx say nothing).
fn title_sex(name: &str) -> Option<bool> {
    let w = words_of(name.split(',').next().unwrap_or(name));
    match w.first().map(String::as_str) {
        Some("mr" | "sir") if w.len() > 1 => Some(true),
        Some("mrs" | "ms" | "miss" | "dame") if w.len() > 1 => Some(false),
        _ => None,
    }
}

/// Whether `a` and `b` are the same but for one word, a full given name that is not the
/// other's (`Jane Smith` and `John Smith`): a name that is already known to be the one cannot
/// also be the other, however an initial would fit both (#603).
pub fn conflicts(a: &str, b: &str) -> bool {
    let (x, y) = (canon(a), canon(b));
    if x.len() != y.len() || x.len() < 2 {
        return false;
    }
    let d: Vec<usize> = (0..x.len()).filter(|&i| x[i] != y[i]).collect();
    d.len() == 1 && {
        let (p, q) = (&x[d[0]], &y[d[0]]);
        p.chars().count() > 1 && q.chars().count() > 1 && p.chars().chain(q.chars()).all(char::is_alphabetic) && !same_given(p, q) && !swapped(p, q)
    }
}

fn swapped(a: &str, b: &str) -> bool {
    let (x, y): (Vec<char>, Vec<char>) = (a.chars().collect(), b.chars().collect());
    x.len() == y.len() && x.len() >= 5 && x != y && {
        let d: Vec<usize> = (0..x.len()).filter(|&i| x[i] != y[i]).collect();
        d.len() == 2 && d[1] == d[0] + 1 && x[d[0]] == y[d[1]] && x[d[1]] == y[d[0]]
    }
}

/// How sure the rules are that `a` and `b` name one entity (module documentation).
#[cfg(test)]
pub fn name_match(a: &str, b: &str) -> f32 {
    name_match_rule(a, b).0
}

/// [`name_match`] and the rule that gave the score: `same` (the same words), `folded` (a title,
/// a company form or the order "Family, Given"), `nickname`, `initial` or `swapped letters`
/// (the lowest rule of the name when several words differ), none for no match.
pub fn name_match_rule(a: &str, b: &str) -> (f32, &'static str) {
    if words_of(a) == words_of(b) {
        return (1.0, "same");
    }
    const NONE: (f32, &str) = (0.0, "");
    if let (Some(s), Some(t)) = (title_sex(a), title_sex(b))
        && s != t
    {
        return NONE;
    }
    let (x, y) = (canon(a), canon(b));
    if x.is_empty() || y.is_empty() {
        return NONE;
    }
    if x == y {
        return (0.98, "folded");
    }
    if x.len() != y.len() || x.len() < 2 {
        return NONE;
    }
    let mut score = 1.0f32;
    let mut rule = "same";
    let mut others = 0;
    for (p, q) in x.iter().zip(&y) {
        if p == q {
            continue;
        }
        others += 1;
        let (s, r) = if same_given(p, q) {
            (0.95, "nickname")
        } else if !p.chars().chain(q.chars()).all(char::is_alphabetic) {
            // A word with a digit is a number or a code (`Person 1`, `Person 19`; `Room 12`,
            // `Room 21`): it names one thing, and no initial or swap rule applies to it.
            return NONE;
        } else if (p.chars().count() == 1 && q.starts_with(p.as_str())) || (q.chars().count() == 1 && p.starts_with(q.as_str())) {
            (0.90, "initial")
        } else if swapped(p, q) {
            (0.80, "swapped letters")
        } else {
            return NONE;
        };
        if s < score {
            score = s;
            rule = r;
        }
    }
    if others > 1 { NONE } else { (score, rule) }
}

/// Keys under which a name is filed so that candidates are found without a scan: each word
/// of three letters or more, as its sorted letters with a nickname turned into its given name
/// (a swap of two letters and a nickname keep the key; an initial is found by the other word).
pub fn block_keys(name: &str) -> Vec<String> {
    let mut v: Vec<String> = canon(name)
        .iter()
        .filter(|w| w.chars().count() >= 3)
        .flat_map(|w| {
            givens(w).into_iter().map(|g| {
                let mut c: Vec<char> = g.chars().collect();
                c.sort_unstable();
                c.into_iter().collect::<String>()
            })
        })
        .collect();
    v.sort();
    v.dedup();
    v
}

/// Keys to look up for a new name: [`block_keys`], and the initial-word case needs no more
/// because the family name is a word of three letters or more in both names.
pub fn lookup_keys(name: &str) -> Vec<String> {
    block_keys(name)
}

/// The text in a parenthesis right after `entity` in `text` (`Maria Lopez (the pianist, not
/// the engineer) lives in Oslo`): its first clause without a leading article, folded. It tells
/// two people of one name apart (`Config::match_threshold`, the guide's "Same name, other
/// person").
pub fn qualifier_in(text: &str, entity: &str) -> Option<String> {
    let lt = text.to_lowercase();
    let le = entity.trim().to_lowercase();
    if le.is_empty() {
        return None;
    }
    let at = lt.find(&le)? + le.len();
    let rest = lt.get(at..)?.trim_start();
    let inner = rest.strip_prefix('(')?;
    let clause = inner.split([')', ',']).next()?;
    let mut w = words_of(clause);
    if matches!(w.first().map(String::as_str), Some("the" | "a" | "an")) {
        w.remove(0);
    }
    (!w.is_empty()).then(|| w.join(" "))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Issue 609. Marks: the Unicode canonical decompositions (UnicodeData.txt) of the Vietnamese letters: `ễ` U+1EC5 is
    /// `e` U+0302 U+0303, `ă` U+0103 is `a` U+0306, `ơ` U+01A1 `o` U+031B, `ư` U+01B0 `u` U+031B, `ạ` U+1EA1 `a` U+0323. A
    /// name typed as base letters and combining marks is the same name. A company form written with dotted letters
    /// is the form.
    #[test]
    fn marks_of_vietnamese_and_decomposed_letters_and_dotted_company_forms() {
        let m = name_match;
        assert_eq!(m("Nguyễn Văn An", "Nguyen Van An"), 1.0);
        assert_eq!(m("Lê Hoàng Dũng", "Le Hoang Dung"), 1.0);
        assert_eq!(m("Phạm Quỳnh Anh", "Pham Quynh Anh"), 1.0);
        assert_eq!(m("Ng\u{75}y\u{65}\u{302}\u{303}n Van An", "Nguyen Van An"), 1.0);
        assert_eq!(m("Initech LLC", "Initech, L.L.C."), 1.0);
        assert_eq!(m("Soylent S.A.", "Soylent"), 0.98);
        // Single letters that are not a form stay words of the name: initials still match as before.
        assert_eq!(m("A. G. Smith", "A. G. Smith"), 1.0);
        assert_eq!(m("Maria S. Lopez", "Maria Lopez"), 0.0);
    }

    #[test]
    fn rules_and_scores() {
        let m = name_match;
        assert_eq!(m("Maria  Lopez.", "maria lopez"), 1.0);
        assert_eq!(m("María Lópeñ", "Maria Lopen"), 1.0);
        assert_eq!(m("Lopez, Maria", "Maria Lopez"), 0.98);
        assert_eq!(m("Dr. Maria Lopez", "Maria Lopez"), 0.98);
        assert_eq!(m("Dr. Maria Lopez", "Prof. Maria Lopez"), 0.98);
        assert_eq!(m("Mr. John Smith", "Mrs. John Smith"), 0.0);
        assert_eq!(m("Mr. Sam Taylor", "Ms. Sam Taylor"), 0.0);
        assert_eq!(m("Mrs. Ann Lee", "Ms. Ann Lee"), 0.98);
        assert_eq!(m("Mr. John Smith", "Mr John Smith"), 1.0);
        assert_eq!(m("Ted Moore", "Theodore Moore"), 0.95);
        assert_eq!(m("Ted Moore", "Edward Moore"), 0.95);
        assert_eq!(m("Acme Corp", "Acme, Inc."), 0.98);
        assert_eq!(m("Acme Corporation", "Acme Corp"), 0.98);
        assert_eq!(m("Bob Weber", "Robert Weber"), 0.95);
        assert_eq!(m("M. Lopez", "Maria Lopez"), 0.90);
        assert_eq!(m("Maria Lopez", "Maria Lpoez"), 0.80);
        // Different people or companies stay apart.
        assert_eq!(m("John Smith Sr.", "John Smith Jr."), 0.0);
        assert_eq!(m("John Smith", "John Smith Jr"), 0.0);
        assert_eq!(m("Mario Rossi", "Maria Rossi"), 0.0);
        assert_eq!(m("John Weber", "Jon Weber"), 0.0);
        assert_eq!(m("Maria Lopez", "Maria Garcia"), 0.0);
        assert_eq!(m("Maria Lopez", "Pedro Lopez"), 0.0);
        assert_eq!(m("Acme Corp", "Acme Labs"), 0.0);
        // Numbers and codes are not names: a digit is no initial, and a swap of digits is another number.
        assert_eq!(m("Person 1", "Person 19"), 0.0);
        assert_eq!(m("Person 19", "Person 1"), 0.0);
        assert_eq!(m("Room 12345", "Room 12354"), 0.0);
        assert_eq!(m("Person 1", "person  1."), 1.0);
        // A single word is not matched by the lower rules.
        assert_eq!(m("Garcia", "Garica"), 0.0);
        // Two differing words are not a match.
        assert_eq!(m("J. L.", "John Lopez"), 0.0);
    }

    #[test]
    fn a_full_given_name_that_is_not_the_other() {
        assert!(conflicts("Jane Smithe", "John Smithe"));
        assert!(!conflicts("Jane Smithe", "J. Smithe"));
        assert!(!conflicts("Bob Weber", "Robert Weber"));
        assert!(!conflicts("Maria Lopez", "Maria Lpoez"));
        assert!(!conflicts("Jane Smithe", "Jane Smithe"));
        assert!(!conflicts("Jane Smithe", "John Smythe"));
    }

    #[test]
    fn candidates_are_found_by_key() {
        let k = |n: &str| block_keys(n);
        let share = |a: &str, b: &str| k(a).iter().any(|x| k(b).contains(x));
        assert!(share("Maria Lopez", "Maria Lpoez"));
        assert!(share("Bob Weber", "Robert Weber"));
        assert!(share("Ted Moore", "Theodore Moore") && share("Ted Moore", "Edward Moore"));
        assert!(share("M. Lopez", "Maria Lopez"));
        assert!(!share("Maria Lopez", "Pedro Garcia"));
    }

    #[test]
    fn the_qualifier_after_a_name() {
        assert_eq!(qualifier_in("Ada Fox (the engineer) lives in Oslo.", "Ada Fox").as_deref(), Some("engineer"));
        assert_eq!(qualifier_in("Ada Fox (the pianist, not the engineer) lives in Rome.", "Ada Fox").as_deref(), Some("pianist"));
        assert_eq!(qualifier_in("Ada Fox lives in Oslo (a city).", "Ada Fox"), None);
    }
}
