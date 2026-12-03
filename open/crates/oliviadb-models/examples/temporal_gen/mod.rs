// SPDX-License-Identifier: AGPL-3.0-only OR LicenseRef-OliviaDB-Commercial
//! A synthetic development set for temporal questions over conversational memory.
//!
//! **Synthetic, for development only.** It is written by this generator (seeded, so every
//! run gives the same set), not taken from any benchmark, and is used only to choose
//! between candidate changes of recall before they are measured on real benchmarks. Its
//! numbers are not benchmark results.
//!
//! Each user has a dated history of chat sessions with an assistant (filler rounds about
//! everyday topics), in which the user mentions dated events: hikes, dinners, medical
//! appointments, purchases, outings, car repairs, and one-off milestones (a move, a new
//! job). Events are mentioned the way people mention them: relative to the session date
//! ("yesterday", "last Tuesday", "two weeks ago", "on the 14th"), relative to another
//! event ("two weeks after the move"), several in one session, and with events of the same
//! kind on nearby dates as distractors. Questions are asked at a date after the last
//! session (a few days to a few weeks later), of the kinds temporal reasoning needs:
//!
//! * `order`: which of two events happened first;
//! * `interval`: how many days between two events;
//! * `ago`: which event of a kind happened about N weeks before the question date (others
//!   of the kind on other dates);
//! * `count`: how many events of a kind in a named month (others in the months around);
//! * `when`: the date of an event mentioned relatively;
//! * `after`: which event of a kind came first after a milestone.
//!
//! Every question names its evidence: the sessions that mention the events it needs.

/// Days since 1970-01-01 from a civil date.
pub fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let mp = (m + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146097 + doe - 719468
}

/// The civil date of a day number.
pub fn civil_from_days(z: i64) -> (i64, i64, i64) {
    let z = z + 719468;
    let era = if z >= 0 { z } else { z - 146096 } / 146097;
    let doe = z - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (if m <= 2 { y + 1 } else { y }, m, d)
}

pub const MONTHS: [&str; 12] = ["January", "February", "March", "April", "May", "June", "July", "August", "September", "October", "November", "December"];
pub const WEEKDAYS: [&str; 7] = ["Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday", "Sunday"];

/// Monday = 0.
pub fn weekday(day: i64) -> usize {
    ((day + 3).rem_euclid(7)) as usize
}

fn ordinal(n: i64) -> String {
    let s = match (n % 10, n % 100) {
        (1, x) if x != 11 => "st",
        (2, x) if x != 12 => "nd",
        (3, x) if x != 13 => "rd",
        _ => "th",
    };
    format!("{n}{s}")
}

/// LongMemEval's date form: "2023/05/20 (Sat) 02:21".
pub fn lme_date(day: i64) -> String {
    let (y, m, d) = civil_from_days(day);
    format!("{y}/{m:02}/{d:02} ({}) 10:00", &WEEKDAYS[weekday(day)][..3])
}

pub fn long_date(day: i64) -> String {
    let (y, m, d) = civil_from_days(day);
    format!("{} {}, {y}", MONTHS[(m - 1) as usize], ordinal(d))
}

/// A small deterministic generator (SplitMix64).
pub struct Rng(u64);

impl Rng {
    pub fn new(seed: u64) -> Rng {
        Rng(seed)
    }
    pub fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }
    pub fn below(&mut self, n: u64) -> u64 {
        self.next() % n.max(1)
    }
    pub fn pick<'a, T>(&mut self, v: &'a [T]) -> &'a T {
        &v[self.below(v.len() as u64) as usize]
    }
    pub fn chance(&mut self, num: u64, den: u64) -> bool {
        self.below(den) < num
    }
}

/// A kind of event: how its instances are told and asked about.
struct Kind {
    /// Instances (the detail that tells two events of the kind apart).
    details: &'static [&'static str],
    /// How a question names each instance (a paraphrase, not the words of the mention).
    alias: &'static [&'static str],
    /// Mentions: `{d}` the detail, `{r}` when (a relative or absolute phrase).
    say: &'static [&'static str],
    /// The `ago`/`after` question: what is asked about (`{w}` = when).
    ask: &'static str,
    /// The `count` question's verb phrase.
    count: &'static str,
}

const KINDS: [Kind; 6] = [
    Kind {
        details: &["Eagle Peak", "Mission Peak", "the Lands End trail", "Mount Diablo", "the Dipsea trail", "Castle Rock"],
        alias: &[
            "the hike up to Eagle Peak",
            "climbing Mission Peak",
            "the coastal walk at Lands End",
            "the hike up Diablo",
            "hiking the Dipsea",
            "the Castle Rock climb",
        ],
        say: &[
            "I went hiking at {d} {r}, and my legs are still sore.",
            "{R} I finally did {d} with my sister. The views were unreal.",
            "Quick update: I hiked {d} {r} and it took us almost four hours.",
            "We did {d} {r}; the last mile was mostly mud.",
        ],
        ask: "Where did I go hiking {w}?",
        count: "go hiking",
    },
    Kind {
        details: &["Sam at Nopa", "my parents at the Thai place on Clement", "Priya at Zuni Cafe", "the team at Flour + Water", "Jordan at the ramen bar"],
        alias: &["eating out with Sam", "the family dinner with my parents", "the evening with Priya", "the team dinner", "ramen with Jordan"],
        say: &[
            "I had dinner with {d} {r}, it was so good to catch up.",
            "{R} I met {d} for dinner and we stayed until they closed.",
            "Dinner with {d} {r} reminded me how much I miss cooking for people.",
        ],
        ask: "Who did I have dinner with {w}?",
        count: "go out for dinner",
    },
    Kind {
        details: &["the dentist", "the dermatologist", "the eye doctor", "the physical therapist", "my GP"],
        alias: &["getting my teeth checked", "the skin check", "the eye exam", "my physio session", "my checkup with my GP"],
        say: &[
            "I saw {d} {r} and everything looks fine.",
            "{R} I had an appointment with {d}; they want me back in six months.",
            "Went to {d} {r}, which I had been putting off for ages.",
        ],
        ask: "Which doctor did I see {w}?",
        count: "see a doctor",
    },
    Kind {
        details: &["a road bike", "a standing desk", "a new laptop", "an espresso machine", "a rowing machine", "noise-cancelling headphones"],
        alias: &[
            "getting the new bike",
            "buying the standing desk",
            "replacing my laptop",
            "getting the coffee machine",
            "buying the rower",
            "buying the headphones",
        ],
        say: &[
            "I bought {d} {r}. Still getting used to it.",
            "{R} I finally ordered {d} after weeks of comparing reviews.",
            "Picked up {d} {r}; it was on sale, so I could not resist.",
        ],
        ask: "What did I buy {w}?",
        count: "buy something big",
    },
    Kind {
        details: &["a concert at the Fillmore", "jazz night at SFJAZZ", "a Warriors game", "a pottery workshop", "a comedy show at Cobb's"],
        alias: &["the Fillmore show", "the jazz night", "the basketball game", "the pottery class", "the stand-up night"],
        say: &["I went to {d} {r} and it was fantastic.", "{R} we went to {d}; I did not expect to enjoy it that much.", "Spent the evening at {d} {r}."],
        ask: "What did I go to {w}?",
        count: "go out to a show or event",
    },
    Kind {
        details: &["an oil change", "new tires", "the brake repair", "a car wash and detailing", "the smog check"],
        alias: &["changing the car's oil", "replacing the tires", "fixing the brakes", "getting the car detailed", "the emissions test"],
        say: &["I took the car in for {d} {r}.", "{R} the car got {d}; it cost more than I hoped.", "Finally got {d} done {r}."],
        ask: "What did I get done on my car {w}?",
        count: "take my car in",
    },
];

/// One-off milestones: (description in questions, mention with `{r}`).
/// How questions name the milestones.
const MILESTONE_ALIAS: [&str; 4] = ["moving into my new place", "starting at Brightline", "getting Miso", "my sister's wedding"];

const MILESTONES: [(&str, &str); 4] = [
    ("the move into my new apartment", "I moved into the new apartment {r}! Boxes everywhere."),
    ("starting my new job at Brightline", "I started my new job at Brightline {r}, the onboarding is intense."),
    ("adopting my cat Miso", "We adopted a cat {r}! Her name is Miso."),
    ("my sister's wedding", "My sister's wedding was {r}; I gave a toast and did not cry. Much."),
];

const TOPICS: [(&str, &[&str]); 8] = [
    (
        "cooking",
        &[
            "How do I keep homemade pasta from sticking together?",
            "Can you suggest a vegetarian dinner I can make in under thirty minutes?",
            "What can I substitute for buttermilk in pancakes?",
        ],
    ),
    (
        "books",
        &[
            "Can you recommend a few novels like The Remains of the Day?",
            "What are some good nonfiction books about the history of maps?",
            "I want to read more poetry. Where should I start?",
        ],
    ),
    (
        "fitness",
        &[
            "How should I structure a beginner strength routine for three days a week?",
            "What is a good stretching routine after running?",
            "How do I avoid shin splints when increasing mileage?",
        ],
    ),
    (
        "travel",
        &[
            "What should I see in Lisbon if I only have two days?",
            "Is it better to book a rail pass or single tickets in Italy?",
            "Any tips for sleeping on long flights?",
        ],
    ),
    (
        "money",
        &[
            "How should I think about an emergency fund?",
            "Can you explain the difference between a Roth and a traditional IRA?",
            "What is a simple way to track monthly spending?",
        ],
    ),
    (
        "work",
        &["How do I write a clear status update for my manager?", "Can you help me structure a one-on-one agenda?", "How do I say no to a meeting politely?"],
    ),
    ("garden", &["What herbs grow well on a sunny balcony?", "Why are my tomato leaves turning yellow?", "When should I repot a fiddle leaf fig?"]),
    (
        "tech",
        &[
            "How do I back up my phone photos without paying for cloud storage?",
            "What is the difference between Wi-Fi 6 and Wi-Fi 6E?",
            "How can I make my old laptop faster?",
        ],
    ),
];

const ANSWER_SENTENCES: [&str; 14] = [
    "That is a great question, and there are a few things worth considering.",
    "A good starting point is to keep it simple and adjust as you learn what works for you.",
    "Many people find that a small, consistent habit beats an ambitious plan they cannot keep.",
    "It also helps to write down what you try, so you can compare results over a few weeks.",
    "If you have any constraints, like time or budget, those should shape the choice first.",
    "You might also look at what experienced people recommend, since they have made the common mistakes already.",
    "One practical option is to try two approaches side by side and keep the one you prefer.",
    "Be careful not to overdo it at the beginning; steady progress is more sustainable.",
    "Here is a rough outline you can adapt: decide the goal, pick a first step, and set a date to review.",
    "Small details matter here, so it is worth testing on a small scale before committing.",
    "If something feels off, it is fine to stop and reconsider rather than push through.",
    "Let me know how it goes and we can refine the plan together.",
    "There is no single right answer, but there are a few reliable rules of thumb.",
    "Most of the benefit comes from the first few changes, so start with those.",
];

#[derive(Debug, Clone)]
pub struct Event {
    pub kind: usize,
    pub detail: String,
    /// How questions name it.
    pub alias: String,
    pub day: i64,
    /// The session that mentions it.
    pub session: usize,
    /// Milestone (not a kind) when set.
    pub milestone: Option<usize>,
}

#[derive(Debug, Clone)]
pub struct Session {
    pub id: String,
    pub day: i64,
    /// Rounds: (user text, assistant text).
    pub rounds: Vec<(String, String)>,
}

#[derive(Debug, Clone)]
pub struct Question {
    pub id: String,
    pub qtype: &'static str,
    pub question: String,
    pub answer: String,
    pub day: i64,
    /// Ids of the sessions that hold the evidence.
    pub evidence: Vec<String>,
}

pub struct User {
    pub id: String,
    pub sessions: Vec<Session>,
    pub events: Vec<Event>,
    pub questions: Vec<Question>,
}

fn when_phrase(rng: &mut Rng, event: i64, session: i64) -> String {
    let gap = session - event;
    let (_, _, d) = civil_from_days(event);
    let wd = WEEKDAYS[weekday(event)];
    match gap {
        0 => rng.pick(&["today", "this morning", "earlier today"]).to_string(),
        1 => rng.pick(&["yesterday", "last night"]).to_string(),
        2..=6 => match rng.below(3) {
            0 => format!("this past {wd}"),
            1 => format!("{gap} days ago"),
            _ => format!("last {wd}"),
        },
        7..=13 => match rng.below(3) {
            0 => "last week".to_string(),
            1 => format!("last {wd}"),
            _ => "a week ago".to_string(),
        },
        _ => match rng.below(3) {
            0 => "a couple of weeks ago".to_string(),
            1 => format!("on the {}", ordinal(d)),
            _ => format!("on {}", long_date(event).rsplit_once(',').unwrap().0),
        },
    }
}

fn cap(s: &str) -> String {
    let mut c = s.chars();
    c.next().map(|f| f.to_uppercase().collect::<String>() + c.as_str()).unwrap_or_default()
}

fn mention(template: &str, detail: &str, when: &str) -> String {
    template.replace("{d}", detail).replace("{R}", &cap(when)).replace("{r}", when)
}

fn filler(rng: &mut Rng) -> (String, String) {
    let (_, qs) = TOPICS[rng.below(TOPICS.len() as u64) as usize];
    let q = rng.pick(qs).to_string();
    let n = 4 + rng.below(5) as usize;
    let mut a = vec![];
    for _ in 0..n {
        a.push(*rng.pick(&ANSWER_SENTENCES));
    }
    (q, a.join(" "))
}

fn ago_phrase(weeks: i64) -> &'static str {
    match weeks {
        1 => "about a week ago",
        2 => "about two weeks ago",
        3 => "about three weeks ago",
        4 => "about a month ago",
        _ => "about five weeks ago",
    }
}

/// One user's history and questions.
pub fn user(seed: u64, idx: usize) -> User {
    let mut rng = Rng::new(seed ^ (idx as u64).wrapping_mul(0x51_7CC1_B727_220A));
    let start = days_from_civil(2023, 1 + rng.below(6) as i64, 1 + rng.below(28) as i64);
    let nsess = 36 + rng.below(12) as usize;
    // Session days: every 2-6 days.
    let mut sdays = vec![];
    let mut d = start;
    for _ in 0..nsess {
        sdays.push(d);
        d += 2 + rng.below(5) as i64;
    }
    let mut sessions: Vec<Session> = sdays.iter().enumerate().map(|(i, &day)| Session { id: format!("u{idx}-s{i:02}"), day, rounds: vec![] }).collect();
    let mut events: Vec<Event> = vec![];
    // Milestones: two per user, early and in the middle.
    let ms = [rng.below(4) as usize, (rng.below(3) as usize + 1 + idx) % 4];
    let ms = if ms[0] == ms[1] { [ms[0], (ms[0] + 1) % 4] } else { ms };
    for (k, &m) in ms.iter().enumerate() {
        let si = if k == 0 { 3 + rng.below(4) as usize } else { nsess / 2 + rng.below(4) as usize };
        let gap = rng.below(3) as i64;
        let day = sdays[si] - gap;
        let w = when_phrase(&mut rng, day, sdays[si]);
        let text = MILESTONES[m].1.replace("{r}", &w);
        sessions[si].rounds.push((text, "Congratulations! That is a big step. How are you settling in?".into()));
        events.push(Event { kind: usize::MAX, detail: MILESTONES[m].0.into(), alias: MILESTONE_ALIAS[m].into(), day, session: si, milestone: Some(m) });
    }
    // Ordinary events: each kind several times, details reused as distractors.
    for (ki, k) in KINDS.iter().enumerate() {
        let n = 4 + rng.below(4) as usize;
        for _ in 0..n {
            let si = 1 + rng.below(nsess as u64 - 1) as usize;
            let gap = rng.below(16) as i64;
            let day = (sdays[si] - gap).max(start);
            let di = rng.below(k.details.len() as u64) as usize;
            let detail = k.details[di].to_string();
            // Relative to a milestone now and then ("two weeks after the move").
            let relm = events.iter().find(|e| e.milestone.is_some() && day - e.day == 14 && e.session < si).cloned();
            let w = match relm {
                Some(m) if rng.chance(1, 2) => format!("two weeks after {}", MILESTONES[m.milestone.unwrap()].0.replace("my ", "")),
                _ => when_phrase(&mut rng, day, sdays[si]),
            };
            let tpl = rng.pick(k.say);
            let text = mention(tpl, &detail, &w);
            let reply = format!(
                "{} {}",
                rng.pick(&["Sounds like a good time!", "Glad to hear it.", "Nice, thanks for sharing.", "That must have been a lot."]),
                rng.pick(&ANSWER_SENTENCES)
            );
            sessions[si].rounds.push((text, reply));
            events.push(Event { kind: ki, detail, alias: k.alias[di].to_string(), day, session: si, milestone: None });
        }
    }
    // Filler rounds (no question twice in a session); then shuffle each session's rounds
    // (events may come first, last, or between).
    for s in sessions.iter_mut() {
        let n = 3 + rng.below(4) as usize;
        let mut k = 0;
        while k < n {
            let f = filler(&mut rng);
            if s.rounds.iter().all(|r| r.0 != f.0) {
                s.rounds.push(f);
                k += 1;
            }
        }
        for i in (1..s.rounds.len()).rev() {
            let j = rng.below(i as u64 + 1) as usize;
            s.rounds.swap(i, j);
        }
    }
    let last = *sdays.last().unwrap();
    let mut questions = vec![];
    let sid = |e: &Event| sessions[e.session].id.clone();
    let desc = |e: &Event| e.alias.clone();
    let ord: Vec<&Event> = events.iter().collect();
    // Events identified by their description (no other event with the same description).
    let unique: Vec<&Event> = ord.iter().copied().filter(|e| ord.iter().filter(|o| desc(o) == desc(e)).count() == 1).collect();
    let mut qn = 0;
    let mut push = |qtype: &'static str, question: String, answer: String, day: i64, evidence: Vec<String>| {
        let mut ev = evidence;
        ev.sort();
        ev.dedup();
        if questions.iter().any(|q: &Question| q.question == question) {
            return;
        }
        questions.push(Question { id: format!("u{idx}-q{qn:02}"), qtype, question, answer, day, evidence: ev });
        qn += 1;
    };
    for _ in 0..4 {
        // order and interval: two uniquely described events, at least 5 days apart, in different sessions.
        for _ in 0..50 {
            let a = *rng.pick(&unique);
            let b = *rng.pick(&unique);
            if a.session == b.session || (a.day - b.day).abs() < 5 {
                continue;
            }
            let qday = last + 1 + rng.below(20) as i64;
            if rng.chance(1, 2) {
                let first = if a.day < b.day { a } else { b };
                push("order", format!("Which happened first, {} or {}?", desc(a), desc(b)), desc(first), qday, vec![sid(a), sid(b)]);
            } else {
                push(
                    "interval",
                    format!("How many days passed between {} and {}?", desc(a), desc(b)),
                    format!("{} days", (a.day - b.day).abs()),
                    qday,
                    vec![sid(a), sid(b)],
                );
            }
            break;
        }
        // ago: an event of a kind that is the only one of its kind in a week-wide window N weeks before the question.
        for _ in 0..80 {
            let e = *rng.pick(&ord);
            if e.milestone.is_some() {
                continue;
            }
            let weeks = 1 + rng.below(5) as i64;
            let qday = e.day + weeks * 7 + rng.below(3) as i64 - 1;
            if qday <= last {
                continue;
            }
            let others = ord.iter().filter(|o| o.kind == e.kind && (o.day - e.day).abs() <= 4).count();
            if others != 1 {
                continue;
            }
            let k = &KINDS[e.kind];
            push("ago", k.ask.replace("{w}", ago_phrase(weeks)), e.detail.clone(), qday, vec![sid(e)]);
            break;
        }
        // count: events of a kind in one month (at least two there, and some outside it).
        for _ in 0..80 {
            let e = *rng.pick(&ord);
            if e.milestone.is_some() {
                continue;
            }
            let (y, m, _) = civil_from_days(e.day);
            let inm: Vec<&Event> = ord.iter().copied().filter(|o| o.kind == e.kind && civil_from_days(o.day).0 == y && civil_from_days(o.day).1 == m).collect();
            let all = ord.iter().filter(|o| o.kind == e.kind).count();
            if inm.len() < 2 || all == inm.len() {
                continue;
            }
            let k = &KINDS[e.kind];
            let qday = last + 1 + rng.below(20) as i64;
            push(
                "count",
                format!("How many times did I {} in {} {y}?", k.count, MONTHS[(m - 1) as usize]),
                inm.len().to_string(),
                qday,
                inm.iter().map(|o| sid(o)).collect(),
            );
            break;
        }
        // when: a uniquely described event mentioned relatively.
        {
            let e = *rng.pick(&unique);
            let qday = last + 1 + rng.below(20) as i64;
            push("when", format!("When was {}?", desc(e)), long_date(e.day), qday, vec![sid(e)]);
        }
        // after: the first event of a kind after a milestone.
        for _ in 0..40 {
            let m = *rng.pick(&ord);
            if m.milestone.is_none() {
                continue;
            }
            let ki = rng.below(KINDS.len() as u64) as usize;
            let mut after: Vec<&Event> = ord.iter().copied().filter(|o| o.kind == ki && o.day > m.day).collect();
            after.sort_by_key(|o| o.day);
            if after.len() < 2 || after[0].day == after[1].day {
                continue;
            }
            let qday = last + 1 + rng.below(20) as i64;
            let kq = KINDS[ki].ask.replace("{w}", &format!("first after {}", m.alias));
            push("after", kq, after[0].detail.clone(), qday, vec![sid(m), sid(after[0])]);
            break;
        }
    }
    User { id: format!("u{idx}"), sessions, events, questions }
}

/// The set: `users` users from `seed`.
pub fn generate(seed: u64, users: usize) -> Vec<User> {
    (0..users).map(|i| user(seed, i)).collect()
}

/// The seed of the committed set.
pub const SEED: u64 = 20261201;
pub const USERS: usize = 12;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn calendar() {
        assert_eq!(days_from_civil(1970, 1, 1), 0);
        assert_eq!(civil_from_days(days_from_civil(2024, 2, 29)), (2024, 2, 29));
        assert_eq!(WEEKDAYS[weekday(days_from_civil(2026, 12, 1))], "Tuesday");
    }
}
