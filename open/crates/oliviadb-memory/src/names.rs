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
    ("tom", "thomas"),
    ("tommy", "thomas"),
    ("ted", "edward"),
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
    ("tony", "anthony"),
    ("andy", "andrew"),
    ("dan", "daniel"),
    ("matt", "matthew"),
    ("pat", "patrick"),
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
        c => c,
    }
}

fn words_of(s: &str) -> Vec<String> {
    let mut out = vec![];
    let mut cur = String::new();
    for c in s.chars().flat_map(char::to_lowercase) {
        if c.is_alphanumeric() {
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
    out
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

fn given(w: &str) -> &str {
    NICKNAMES.iter().find(|(n, _)| *n == w).map_or(w, |(_, g)| g)
}

fn swapped(a: &str, b: &str) -> bool {
    let (x, y): (Vec<char>, Vec<char>) = (a.chars().collect(), b.chars().collect());
    x.len() == y.len() && x.len() >= 5 && x != y && {
        let d: Vec<usize> = (0..x.len()).filter(|&i| x[i] != y[i]).collect();
        d.len() == 2 && d[1] == d[0] + 1 && x[d[0]] == y[d[1]] && x[d[1]] == y[d[0]]
    }
}

/// How sure the rules are that `a` and `b` name one entity (module documentation).
pub fn name_match(a: &str, b: &str) -> f32 {
    if words_of(a) == words_of(b) {
        return 1.0;
    }
    let (x, y) = (canon(a), canon(b));
    if x.is_empty() || y.is_empty() {
        return 0.0;
    }
    if x == y {
        return 0.98;
    }
    if x.len() != y.len() || x.len() < 2 {
        return 0.0;
    }
    let mut score = 1.0f32;
    let mut others = 0;
    for (p, q) in x.iter().zip(&y) {
        if p == q {
            continue;
        }
        others += 1;
        let s = if given(p) == given(q) {
            0.95
        } else if !p.chars().chain(q.chars()).all(char::is_alphabetic) {
            // A word with a digit is a number or a code (`Person 1`, `Person 19`; `Room 12`,
            // `Room 21`): it names one thing, and no initial or swap rule applies to it.
            return 0.0;
        } else if (p.chars().count() == 1 && q.starts_with(p.as_str())) || (q.chars().count() == 1 && p.starts_with(q.as_str())) {
            0.90
        } else if swapped(p, q) {
            0.80
        } else {
            return 0.0;
        };
        score = score.min(s);
    }
    if others > 1 { 0.0 } else { score }
}

/// Keys under which a name is filed so that candidates are found without a scan: each word
/// of three letters or more, as its sorted letters with a nickname turned into its given name
/// (a swap of two letters and a nickname keep the key; an initial is found by the other word).
pub fn block_keys(name: &str) -> Vec<String> {
    let mut v: Vec<String> = canon(name)
        .iter()
        .filter(|w| w.chars().count() >= 3)
        .map(|w| {
            let mut c: Vec<char> = given(w).chars().collect();
            c.sort_unstable();
            c.into_iter().collect()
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

    #[test]
    fn rules_and_scores() {
        let m = name_match;
        assert_eq!(m("Maria  Lopez.", "maria lopez"), 1.0);
        assert_eq!(m("María Lópeñ", "Maria Lopen"), 1.0);
        assert_eq!(m("Lopez, Maria", "Maria Lopez"), 0.98);
        assert_eq!(m("Dr. Maria Lopez", "Maria Lopez"), 0.98);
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
    fn candidates_are_found_by_key() {
        let k = |n: &str| block_keys(n);
        let share = |a: &str, b: &str| k(a).iter().any(|x| k(b).contains(x));
        assert!(share("Maria Lopez", "Maria Lpoez"));
        assert!(share("Bob Weber", "Robert Weber"));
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
