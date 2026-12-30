//! Qualité de la recherche d'abonnements sur les fichiers synthétiques du banc
//! d'essai (`examples/subscriptions_eval`). Les planchers laissent un peu de
//! marge sous les résultats mesurés.

#[path = "../examples/subscriptions_eval/cases.rs"]
mod cases;

use std::collections::HashSet;

use bp_core::subscriptions::{Status, detect};

fn check(make: fn(u64) -> cases::Sample) {
    let (mut found, mut missed, mut extra) = (0, 0, 0);
    for seed in 1..9 {
        let sample = make(seed);
        let report = detect(&sample.document, None, cases::today());
        let mut free: Vec<_> = report.items.iter().collect();
        for t in &sample.truths {
            let wanted: HashSet<u64> = t.operations.iter().copied().collect();
            let same = free.iter().position(|s| {
                let got: HashSet<u64> = s.operations.iter().copied().collect();
                let common = got.intersection(&wanted).count();
                common * 10 >= got.union(&wanted).count() * 6
                    && s.cadence == t.cadence
                    && (s.status == Status::Ended) == t.ended
            });
            match same {
                Some(k) => {
                    free.remove(k);
                    found += 1;
                }
                None => {
                    println!("{seed} : {}", t.case);
                    missed += 1;
                }
            }
        }
        extra += free.len();
        assert_eq!(
            sample.truths.iter().filter(|t| t.increase).count() > 0,
            report.items.iter().any(|s| s.increase().is_some())
        );
    }
    assert!(found * 100 >= (found + missed) * 97, "{missed} manques");
    assert!(found * 100 >= (found + extra) * 95, "{extra} en trop");
}

#[test]
fn tuning_set() {
    check(cases::tuning);
}

#[test]
fn second_set() {
    check(cases::second);
}

#[test]
fn held_out_set() {
    check(cases::held_out);
}
