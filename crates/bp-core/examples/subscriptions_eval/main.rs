//! Banc d'essai de la recherche d'abonnements.
//!
//! `cargo run --release -p bp-core --example subscriptions_eval` : précision
//! et rappel sur les fichiers synthétiques (`DETAIL=1` : manques et faux
//! positifs ; `HELD_OUT=1` : jeu de vérification au lieu des jeux de réglage),
//! puis temps de calcul sur un gros historique.
//!
//! `… -- <fichier.bp>` : liste trouvée dans un fichier.
//!
//! `EXPORT=<dossier>` : écrit les fichiers synthétiques et leurs réponses,
//! pour comparer avec un autre programme.

mod cases;

use std::collections::{BTreeMap, HashSet};
use std::time::{Duration, Instant};

use bp_core::model::{Amount, Date, Document};
use bp_core::subscriptions::{Report, Status, detect, status_label};

const SEEDS: std::ops::Range<u64> = 1..41;

#[derive(Default)]
struct Score {
    found: usize,
    missed: usize,
    wrong: usize,
    cadence: usize,
    ended: usize,
    monthly: (usize, usize),
    increase: usize,
}

fn overlap(a: &[u64], b: &[u64]) -> f64 {
    let a: HashSet<&u64> = a.iter().collect();
    let b: HashSet<&u64> = b.iter().collect();
    a.intersection(&b).count() as f64 / a.union(&b).count().max(1) as f64
}

fn compare(
    sample: &cases::Sample,
    report: &Report,
    score: &mut Score,
    cases_seen: &mut BTreeMap<&'static str, (usize, usize)>,
    detail: bool,
) {
    let mut free: Vec<usize> = (0..report.items.len()).collect();
    for t in &sample.truths {
        let seen = cases_seen.entry(t.case).or_default();
        seen.1 += 1;
        let best = free
            .iter()
            .enumerate()
            .map(|(k, &i)| (k, overlap(&t.operations, &report.items[i].operations)))
            .max_by(|a, b| a.1.total_cmp(&b.1))
            .filter(|(_, o)| *o >= 0.6);
        let Some((k, _)) = best else {
            score.missed += 1;
            if detail {
                println!("  manque : {} ({} opérations)", t.case, t.operations.len());
            }
            continue;
        };
        let item = &report.items[free.remove(k)];
        seen.0 += 1;
        score.found += 1;
        score.cadence += usize::from(item.cadence == t.cadence);
        score.ended += usize::from((item.status == Status::Ended) == t.ended);
        if let Some(cents) = t.monthly_cents {
            score.monthly.1 += 1;
            let right = (item.monthly.0 / 100 - cents).abs() <= 2;
            score.monthly.0 += usize::from(right);
            if detail && !right {
                println!(
                    "  coût : {} attendu {cents}, trouvé {}",
                    t.case,
                    item.monthly.0 / 100
                );
            }
        }
        let right = item.increase().is_some() == t.increase;
        score.increase += usize::from(right);
        if detail && !right {
            println!(
                "  hausse : {} attendue {} {:?}",
                t.case, t.increase, item.changes
            );
        }
        if detail && (item.cadence != t.cadence || (item.status == Status::Ended) != t.ended) {
            println!(
                "  rythme ou état : {} {:?} {:?}",
                t.case, item.cadence, item.status
            );
        }
    }
    score.wrong += free.len();
    if detail {
        for i in free {
            let s = &report.items[i];
            println!(
                "  en trop : {} {:?} {} × {} ({:.0} %)",
                s.label,
                s.cadence,
                s.count,
                s.usual.format(2, ','),
                s.confidence * 100.0
            );
        }
    }
}

fn percent(n: usize, total: usize) -> f64 {
    100.0 * n as f64 / total.max(1) as f64
}

fn quality(name: &str, make: fn(u64) -> cases::Sample, detail: bool) {
    let mut score = Score::default();
    let mut by_case = BTreeMap::new();
    let mut operations = 0;
    for seed in SEEDS {
        let sample = make(seed);
        operations += sample
            .document
            .accounts
            .iter()
            .map(|a| a.operations.len())
            .sum::<usize>();
        if let Ok(dir) = std::env::var("EXPORT") {
            export(&dir, name, seed, &sample);
        }
        let report = detect(&sample.document, None, cases::today());
        if detail {
            println!("fichier {seed}");
        }
        compare(&sample, &report, &mut score, &mut by_case, detail);
    }
    let total = score.found + score.missed;
    println!(
        "── {name} : {} fichiers, {operations} opérations, {total} dépenses à retrouver",
        SEEDS.count()
    );
    println!(
        "rappel              : {:5.1} % ({} sur {total})",
        percent(score.found, total),
        score.found
    );
    println!(
        "précision           : {:5.1} % ({} en trop)",
        percent(score.found, score.found + score.wrong),
        score.wrong
    );
    println!(
        "rythme juste        : {:5.1} %",
        percent(score.cadence, score.found)
    );
    println!(
        "état juste          : {:5.1} %",
        percent(score.ended, score.found)
    );
    println!(
        "coût mensuel juste  : {:5.1} % (montants fixes)",
        percent(score.monthly.0, score.monthly.1)
    );
    println!(
        "hausse bien jugée   : {:5.1} %",
        percent(score.increase, score.found)
    );
    for (case, (found, total)) in by_case {
        if found < total {
            println!("  {case} : {found} sur {total}");
        }
    }
}

fn export(dir: &str, name: &str, seed: u64, sample: &cases::Sample) {
    std::fs::create_dir_all(dir).expect("dossier");
    let stem = format!("{dir}/{name}-{seed:02}");
    let truths: String = sample
        .truths
        .iter()
        .map(|t| {
            let ops: Vec<String> = t.operations.iter().map(u64::to_string).collect();
            format!("{}\t{:?}\t{}\n", t.case, t.cadence, ops.join(","))
        })
        .collect();
    std::fs::write(format!("{stem}.txt"), truths).expect("réponses");
    let json = bp_core::json::to_json(&sample.document).expect("json");
    std::fs::write(format!("{stem}.json"), json).expect("fichier");
}

fn list(document: &Document, today: Date) {
    let report = detect(document, None, today);
    println!(
        "{} dépenses, {} opérations examinées, connues jusqu'au {}",
        report.items.len(),
        report.examined,
        report
            .known_until
            .map(|d| d.to_string())
            .unwrap_or_default()
    );
    for s in &report.items {
        println!(
            "{:3.0} % | {:<34} | {:<22} | {:<14} | {:>4} | {:>9}{} | {:>9}/mois | {} → {} | {} | manq. {} doubles {} remb. {} pauses {}",
            s.confidence * 100.0,
            s.label,
            s.kind.label(),
            s.cadence.label(),
            s.count,
            s.usual.format(2, ','),
            if s.variable { "~" } else { " " },
            s.monthly.format(2, ','),
            s.first,
            s.last,
            status_label(s),
            s.evidence.missed,
            s.duplicates,
            s.refunds,
            s.pauses.len(),
        );
    }
}

/// Gros historique : les fichiers synthétiques bout à bout, décalés dans le
/// temps, avec des identifiants distincts.
fn large(count: usize) -> Document {
    let mut out = cases::tuning(1).document;
    out.accounts.iter_mut().for_each(|a| a.operations.clear());
    let mut uid = 1;
    let mut total = 0;
    for round in 0.. {
        let sample = cases::tuning(100 + round);
        let shift = 4 * 365 * (round % 6) as i32;
        for (a, account) in sample.document.accounts.into_iter().enumerate() {
            for mut op in account.operations {
                op.uid = uid;
                op.date = Date(op.date.0 - shift);
                op.mark_date = op.date;
                uid += 1;
                out.accounts[a].operations.push(op);
                total += 1;
                if total == count {
                    out.accounts
                        .iter_mut()
                        .for_each(|a| a.operations.sort_by_key(|o| o.date));
                    return out;
                }
            }
        }
    }
    unreachable!()
}

fn speed(name: &str, document: &Document) {
    let n: usize = document.accounts.iter().map(|a| a.operations.len()).sum();
    let mut times: Vec<Duration> = Vec::new();
    let mut found = 0;
    for _ in 0..15 {
        let start = Instant::now();
        found = detect(document, None, cases::today()).items.len();
        times.push(start.elapsed());
    }
    let first = times[0];
    times.sort();
    println!(
        "{name} : {n} opérations, {found} dépenses ; premier passage {first:.1?}, médiane {:.1?}, maximum {:.1?}",
        times[times.len() / 2],
        times[times.len() - 1]
    );
}

fn main() {
    let detail = std::env::var_os("DETAIL").is_some();
    if let Some(path) = std::env::args().nth(1) {
        let document = bp_core::file::open(path.as_ref(), None)
            .expect("fichier lisible")
            .document;
        list(&document, Date::today());
        speed("temps", &document);
        return;
    }
    if std::env::var_os("HELD_OUT").is_some() {
        quality("verification", cases::held_out, detail);
        return;
    }
    quality("reglage", cases::tuning, detail);
    quality("reglage-2", cases::second, detail);
    speed("temps", &large(100_000));
    // Pire cas : aucun libellé ne se répète.
    let mut unique = large(100_000);
    for op in unique.accounts.iter_mut().flat_map(|a| &mut a.operations) {
        op.payee = format!("{} REF{:08}", op.payee, op.uid);
        op.amount = Amount(op.amount.0);
    }
    speed("temps, libellés tous différents", &unique);
}
