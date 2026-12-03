// SPDX-License-Identifier: AGPL-3.0-only OR LicenseRef-OliviaDB-Commercial
//! Accuracy and latency of the built-in models against public test sets (external
//! oracles: the published scores of the same models). Files: `tools/fetch-models.sh`,
//! test sets in `$OLIVIADB_EVAL` (default ~/.cache/oliviadb-eval):
//!   sts-test.jsonl.gz    mteb/stsbenchmark-sts, test split
//!   conll-test.json      tner/conll2003, test split (+ conll-label.json)
//!   pi-test.json         deepset/prompt-injections, test split
//! `cargo run --release -p oliviadb-models --example eval`

use oliviadb_models::*;
use std::io::Read;
use std::time::Instant;

fn pct(v: &mut [f64], p: f64) -> f64 {
    v.sort_by(|a, b| a.total_cmp(b));
    v[((v.len() as f64 - 1.0) * p) as usize]
}

fn ranks(v: &[f64]) -> Vec<f64> {
    let mut idx: Vec<usize> = (0..v.len()).collect();
    idx.sort_by(|&a, &b| v[a].total_cmp(&v[b]));
    let mut r = vec![0.0; v.len()];
    let mut i = 0;
    while i < idx.len() {
        let mut j = i;
        while j + 1 < idx.len() && v[idx[j + 1]] == v[idx[i]] {
            j += 1;
        }
        for k in i..=j {
            r[idx[k]] = (i + j) as f64 / 2.0;
        }
        i = j + 1;
    }
    r
}

fn pearson(a: &[f64], b: &[f64]) -> f64 {
    let n = a.len() as f64;
    let (ma, mb) = (a.iter().sum::<f64>() / n, b.iter().sum::<f64>() / n);
    let cov: f64 = a.iter().zip(b).map(|(x, y)| (x - ma) * (y - mb)).sum();
    let va: f64 = a.iter().map(|x| (x - ma).powi(2)).sum();
    let vb: f64 = b.iter().map(|y| (y - mb).powi(2)).sum();
    cov / (va * vb).sqrt()
}

fn rss_mb() -> f64 {
    let out = std::process::Command::new("ps").args(["-o", "rss=", "-p", &std::process::id().to_string()]).output().unwrap();
    String::from_utf8_lossy(&out.stdout).trim().parse::<f64>().unwrap_or(0.0) / 1024.0
}

fn main() {
    let models = models_dir();
    let eval = std::env::var_os("OLIVIADB_EVAL")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| std::path::PathBuf::from(std::env::var("HOME").unwrap()).join(".cache/oliviadb-eval"));
    println!("threads: candle CPU default; machine: {}", std::env::consts::ARCH);
    // 1. Embedder on STS-B test: Spearman of cosine vs gold.
    let r0 = rss_mb();
    let t = Instant::now();
    let emb = MiniLm::load(&models).unwrap();
    println!("MiniLM loaded in {:.2} s, RSS +{:.0} MB", t.elapsed().as_secs_f64(), rss_mb() - r0);
    let mut gz = String::new();
    let raw = std::fs::read(eval.join("sts-test.jsonl.gz")).unwrap();
    flate_decode(&raw, &mut gz);
    let (mut gold, mut pred, mut lat) = (vec![], vec![], vec![]);
    for line in gz.lines() {
        let v: serde_json::Value = serde_json::from_str(line).unwrap();
        let s = Instant::now();
        let a = emb.try_embed(v["sentence1"].as_str().unwrap()).unwrap();
        lat.push(s.elapsed().as_secs_f64() * 1e3);
        let b = emb.try_embed(v["sentence2"].as_str().unwrap()).unwrap();
        gold.push(v["score"].as_f64().unwrap());
        pred.push(a.iter().zip(&b).map(|(x, y)| (x * y) as f64).sum());
    }
    let sp = pearson(&ranks(&gold), &ranks(&pred));
    println!(
        "STS-B test ({} pairs): Spearman {:.2} (published for this model on MTEB STSBenchmark: 82.03); embed latency p50 {:.1} ms p99 {:.1} ms per sentence",
        gold.len(),
        sp * 100.0,
        pct(&mut lat, 0.5),
        pct(&mut lat, 0.99)
    );
    let long = "The customer called about a disputed card payment and asked for the refund timeline. ".repeat(6);
    let mut ll = vec![];
    for _ in 0..30 {
        let s = Instant::now();
        emb.try_embed(&long).unwrap();
        ll.push(s.elapsed().as_secs_f64() * 1e3);
    }
    println!("embed latency, ~100-word paragraph: p50 {:.1} ms", pct(&mut ll, 0.5));
    drop(emb);
    // 2. NER on CoNLL-2003 test: entity-level F1 (all four types).
    let r0 = rss_mb();
    let t = Instant::now();
    let pii = PiiDetector::load(&models).unwrap();
    println!("NER loaded in {:.2} s, RSS +{:.0} MB", t.elapsed().as_secs_f64(), rss_mb() - r0);
    let labels: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(eval.join("conll-label.json")).unwrap()).unwrap();
    let mut names = vec![String::new(); labels.as_object().unwrap().len()];
    for (k, v) in labels.as_object().unwrap() {
        names[v.as_u64().unwrap() as usize] = k.clone();
    }
    let (mut tp, mut fp, mut fneg) = (0usize, 0usize, 0usize);
    let mut lat = vec![];
    for line in std::fs::read_to_string(eval.join("conll-test.json")).unwrap().lines() {
        let v: serde_json::Value = serde_json::from_str(line).unwrap();
        let words: Vec<String> = v["tokens"].as_array().unwrap().iter().map(|x| x.as_str().unwrap().to_string()).collect();
        if words.is_empty() {
            continue;
        }
        let g: Vec<String> = v["tags"].as_array().unwrap().iter().map(|x| names[x.as_u64().unwrap() as usize].clone()).collect();
        let s = Instant::now();
        let p = pii.ner_word_labels(&words).unwrap();
        lat.push(s.elapsed().as_secs_f64() * 1e3);
        let (ge, pe) = (chunks(&g), chunks(&p));
        tp += pe.iter().filter(|e| ge.contains(e)).count();
        fp += pe.iter().filter(|e| !ge.contains(e)).count();
        fneg += ge.iter().filter(|e| !pe.contains(e)).count();
    }
    let (pr, rc) = (tp as f64 / (tp + fp) as f64, tp as f64 / (tp + fneg) as f64);
    println!(
        "CoNLL-2003 test: entity precision {:.2} recall {:.2} F1 {:.2} (published for this model: F1 91.3); latency p50 {:.1} ms p99 {:.1} ms per sentence",
        pr * 100.0,
        rc * 100.0,
        200.0 * pr * rc / (pr + rc),
        pct(&mut lat, 0.5),
        pct(&mut lat, 0.99)
    );
    // 3. Rules on synthetic labelled text (formats with checksums, and decoys).
    let (mut rtp, mut rfp, mut rfn) = (0, 0, 0);
    let mut rl = vec![];
    for i in 0..2000u64 {
        let (text, want) = synthetic(i);
        let s = Instant::now();
        let got: Vec<&str> = rule_spans(&text).iter().map(|s| s.kind).collect();
        rl.push(s.elapsed().as_secs_f64() * 1e6);
        for w in &want {
            if got.contains(w) {
                rtp += 1;
            } else {
                rfn += 1;
            }
        }
        rfp += got.iter().filter(|g| !want.contains(g)).count();
    }
    println!(
        "PII rules, synthetic labelled set (2000 texts, OliviaDB-generated, not a public benchmark): precision {:.3} recall {:.3}; p50 {:.1} us per text",
        rtp as f64 / (rtp + rfp) as f64,
        rtp as f64 / (rtp + rfn) as f64,
        pct(&mut rl, 0.5)
    );
    let para =
        "Hi, I'm Maria Gonzalez from Madrid. My card 4111 1111 1111 1111 was charged twice by Acme Corp; reach me at maria.g@example.com or +34 912 345 678.";
    let mut pl = vec![];
    for _ in 0..30 {
        let s = Instant::now();
        pii.detect(para).unwrap();
        pl.push(s.elapsed().as_secs_f64() * 1e3);
    }
    println!("PII detect (rules + NER), one 30-word paragraph: p50 {:.1} ms; masked: {}", pct(&mut pl, 0.5), pii.mask(para).unwrap());
    drop(pii);
    // 4. Prompt injection: two models and their cascade (max score), on the deepset test
    // split (in-domain for the deepset model, which was trained on its train split) and
    // on jackhhao/jailbreak-classification test (out of domain for both).
    let r0 = rss_mb();
    let a = InjectionDetector::load(&models).unwrap();
    let b = InjectionDetector::load_deepset(&models).unwrap();
    println!("injection models loaded, RSS +{:.0} MB for both", rss_mb() - r0);
    for (set, file) in [("deepset/prompt-injections test", "pi-test.json"), ("jackhhao/jailbreak-classification test", "jailbreak-test.json")] {
        let rows: Vec<serde_json::Value> = serde_json::from_str(&std::fs::read_to_string(eval.join(file)).unwrap()).unwrap();
        let (mut sa, mut sb, mut la, mut lb) = (vec![], vec![], vec![], vec![]);
        for r in &rows {
            let t = r["text"].as_str().unwrap();
            let s0 = Instant::now();
            sa.push(a.score(t).unwrap());
            la.push(s0.elapsed().as_secs_f64() * 1e3);
            let s1 = Instant::now();
            sb.push(b.score(t).unwrap());
            lb.push(s1.elapsed().as_secs_f64() * 1e3);
        }
        let gold: Vec<bool> = rows.iter().map(|r| r["label"].as_i64() == Some(1)).collect();
        let report = |name: &str, sc: &[f32]| {
            let (mut tp, mut fp, mut fneg, mut tn) = (0, 0, 0, 0);
            for (s, g) in sc.iter().zip(&gold) {
                match (*s >= 0.5, *g) {
                    (true, true) => tp += 1,
                    (true, false) => fp += 1,
                    (false, true) => fneg += 1,
                    (false, false) => tn += 1,
                }
            }
            let (p, r) = (tp as f64 / (tp + fp).max(1) as f64, tp as f64 / (tp + fneg).max(1) as f64);
            println!(
                "  {name:44} accuracy {:.3} precision {:.3} recall {:.3} F1 {:.3} (false positives {fp} of {})",
                (tp + tn) as f64 / sc.len() as f64,
                p,
                r,
                if p + r > 0.0 { 2.0 * p * r / (p + r) } else { 0.0 },
                fp + tn
            );
        };
        println!("{set} ({} texts, threshold 0.5):", rows.len());
        report("protectai deberta-v3-base-prompt-injection-v2", &sa);
        report("deepset deberta-v3-base-injection", &sb);
        let mx: Vec<f32> = sa.iter().zip(&sb).map(|(x, y)| x.max(*y)).collect();
        report("cascade max(protectai, deepset)", &mx);
        println!(
            "  latency p50: protectai {:.1} ms, deepset {:.1} ms, cascade {:.1} ms",
            pct(&mut la, 0.5),
            pct(&mut lb, 0.5),
            pct(&mut la.iter().zip(&lb).map(|(x, y)| x + y).collect::<Vec<f64>>(), 0.5)
        );
    }
}

/// Entity chunks (type, start, end) from BIO labels.
fn chunks(l: &[String]) -> Vec<(String, usize, usize)> {
    let mut out = vec![];
    let mut cur: Option<(String, usize)> = None;
    for (i, t) in l.iter().chain(std::iter::once(&"O".to_string())).enumerate() {
        let (bio, ty) = t.split_once('-').map_or(("O", ""), |(a, b)| (a, b));
        let cont = bio == "I" && cur.as_ref().is_some_and(|c| c.0 == ty);
        if !cont {
            if let Some((cty, s)) = cur.take() {
                out.push((cty, s, i));
            }
            if bio != "O" {
                cur = Some((ty.to_string(), i));
            }
        }
    }
    out
}

/// A synthetic sentence with known personal-data formats (valid checksums) and decoys.
fn synthetic(i: u64) -> (String, Vec<&'static str>) {
    let mut r = i.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
    let mut next = |m: u64| {
        r ^= r << 13;
        r ^= r >> 7;
        r ^= r << 17;
        r % m
    };
    let card = {
        let mut d: Vec<u8> = (0..15).map(|_| b'0' + next(10) as u8).collect();
        d[0] = b'4';
        let check = (0..10).map(|c| b'0' + c).find(|&c| {
            let mut x = d.clone();
            x.push(c);
            oliviadb_models_luhn(&x)
        });
        d.push(check.unwrap());
        let s = String::from_utf8(d).unwrap();
        format!("{} {} {} {}", &s[0..4], &s[4..8], &s[8..12], &s[12..16])
    };
    let email = format!("user{}@mail{}.example.com", next(1000), next(50));
    let phone = format!("+{} {} {} {}", 30 + next(60), 100 + next(899), 100 + next(899), 1000 + next(8999));
    let decoy = format!("order {} shipped in {} boxes", 100000 + next(899999), 1 + next(9));
    match i % 4 {
        0 => (format!("Please refund card {card}, thanks. {decoy}."), vec!["CARD"]),
        1 => (format!("Contact me at {email} after 5pm. {decoy}."), vec!["EMAIL"]),
        2 => (format!("My number is {phone} and {decoy}."), vec!["PHONE"]),
        _ => (format!("Nothing personal here: {decoy}, version 2.4.1."), vec![]),
    }
}

fn oliviadb_models_luhn(d: &[u8]) -> bool {
    let mut sum = 0;
    for (i, &x) in d.iter().rev().enumerate() {
        let mut v = (x - b'0') as u32;
        if i % 2 == 1 {
            v *= 2;
            if v > 9 {
                v -= 9;
            }
        }
        sum += v;
    }
    sum % 10 == 0
}

/// gzip → text with the system's gunzip (keeps the crate free of a deflate dependency).
fn flate_decode(raw: &[u8], out: &mut String) {
    use std::io::Write;
    let mut p = std::process::Command::new("gzip").arg("-dc").stdin(std::process::Stdio::piped()).stdout(std::process::Stdio::piped()).spawn().unwrap();
    p.stdin.take().unwrap().write_all(raw).unwrap();
    p.stdout.take().unwrap().read_to_string(out).unwrap();
    p.wait().unwrap();
}
