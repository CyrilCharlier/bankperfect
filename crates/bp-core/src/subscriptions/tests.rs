use super::*;
use crate::i18n::with_lang;
use crate::manage::{add_account, new_document};
use crate::scheduler::add_months;

fn date(y: i32, m: u32, d: u32) -> Date {
    Date::from_ymd(y, m, d).unwrap()
}

const TODAY: (i32, u32, u32) = (2026, 12, 20);

fn today() -> Date {
    date(TODAY.0, TODAY.1, TODAY.2)
}

fn document() -> Document {
    let mut document = new_document("Compte courant", Amount::ZERO);
    add_account(&mut document, "Compte joint", Amount::ZERO);
    document
        .accounts
        .iter_mut()
        .for_each(|a| a.operations.clear());
    document
}

fn push(document: &mut Document, account: usize, day: Date, payee: &str, cents: i64) -> u64 {
    let uid = 1 + document
        .accounts
        .iter()
        .map(|a| a.operations.len() as u64)
        .sum::<u64>();
    document.accounts[account].operations.push(Operation {
        uid,
        date: day,
        mark_date: day,
        tack: Default::default(),
        mode: Mode::Standard(if cents > 0 {
            StandardMode::VirementRecu
        } else {
            StandardMode::Prelevement
        }),
        payee: payee.into(),
        details: String::new(),
        category: None,
        amount: Amount::from_cents(cents),
        extra: Vec::new(),
    });
    uid
}

/// `count` échéances mensuelles jusqu'à décembre 2026.
fn monthly(document: &mut Document, account: usize, day: u32, payee: &str, cents: i64, count: i64) {
    for back in (0..count).rev() {
        let due = add_months(date(2026, 12, day), -back, Some(day as u8)).unwrap();
        push(document, account, due, payee, -cents);
    }
}

fn find(document: &Document) -> Report {
    with_lang(Lang::Fr, || detect(document, None, today()))
}

#[test]
fn costs_are_brought_back_to_a_month() {
    let mut doc = document();
    for y in 2023..=2026 {
        push(&mut doc, 0, date(y, 5, 12), "PRLV SEPA OVHCLOUD", -12_000);
    }
    let report = find(&doc);
    assert_eq!(report.items.len(), 1);
    let s = &report.items[0];
    assert_eq!(s.cadence, Cadence::Annual);
    assert_eq!(s.kind, Kind::Subscription);
    assert_eq!(s.monthly, Amount::from_cents(1000));
    assert_eq!(s.annual, Amount::from_cents(12_000));
    assert_eq!(s.next, Some(date(2027, 5, 12)));
}

#[test]
fn price_increase_is_reported_for_a_year() {
    let mut doc = document();
    monthly(&mut doc, 0, 5, "PRLV SEPA NETFLIX.COM", 1349, 12);
    for op in doc.accounts[0].operations.iter_mut().skip(8) {
        op.amount = Amount::from_cents(-1499);
    }
    let s = find(&doc).items.remove(0);
    let change = s.increase().unwrap();
    assert_eq!(change.date, date(2026, 9, 5));
    assert_eq!(change.from, Amount::from_cents(1349));
    assert_eq!(s.usual, Amount::from_cents(1499));
    with_lang(Lang::Fr, || assert_eq!(status_label(&s), "Hausse de 11 %"));
}

#[test]
fn two_contracts_with_one_merchant_stay_apart() {
    let mut doc = document();
    monthly(&mut doc, 0, 8, "PRLV SEPA FREE MOBILE", 1599, 14);
    monthly(&mut doc, 0, 8, "PRLV SEPA FREE MOBILE", 899, 14);
    let mut costs: Vec<i64> = find(&doc).items.iter().map(|s| s.monthly.0 / 100).collect();
    costs.sort();
    assert_eq!(costs, [899, 1599]);
}

#[test]
fn duplicates_and_refunds_are_kept_with_the_expense() {
    let mut doc = document();
    monthly(&mut doc, 0, 10, "PRLV SEPA SPOTIFY", 1099, 10);
    push(&mut doc, 0, date(2026, 6, 12), "PRLV SEPA SPOTIFY", -1099);
    push(&mut doc, 0, date(2026, 6, 20), "VIR SPOTIFY", 1099);
    let s = find(&doc).items.remove(0);
    assert_eq!((s.count, s.duplicates, s.refunds), (10, 1, 1));
    assert_eq!(s.operations.len(), 12);
    assert_eq!(s.paid, Amount::from_cents(10_990));
}

#[test]
fn ended_expenses_leave_the_total() {
    let mut doc = document();
    monthly(&mut doc, 0, 5, "PRLV SEPA NETFLIX.COM", 1000, 12);
    for m in 1..=8 {
        push(&mut doc, 0, date(2025, m, 9), "PRLV SEPA CANAL PLUS", -2500);
    }
    let report = find(&doc);
    assert_eq!(report.items.len(), 2);
    assert!(!report.items[0].is_ended());
    assert!(report.items[1].is_ended());
    assert_eq!(report.items[1].next, None);
    let sum = total(report.items.iter(), "€", None);
    assert_eq!((sum.count, sum.monthly), (1, Amount::from_cents(1000)));
}

#[test]
fn transfers_between_accounts_are_not_expenses() {
    let mut doc = document();
    for back in 0..12 {
        let day = add_months(date(2026, 12, 3), -back, Some(3)).unwrap();
        push(&mut doc, 0, day, "VIR SEPA M DURAND", -45_000);
        push(&mut doc, 1, Date(day.0 + 1), "VIR SEPA M DURAND", 45_000);
        push(&mut doc, 0, day, "Transfert vers le compte Livret", -10_000);
    }
    assert_eq!(find(&doc).items, []);
}

#[test]
fn parts_of_a_split_count_once() {
    let mut doc = document();
    for back in (0..10).rev() {
        let day = add_months(date(2026, 12, 7), -back, Some(7)).unwrap();
        // Les parts changent, pas le total.
        push(&mut doc, 0, day, "[1/2] PRLV SEPA MAIF", -2000 - back);
        push(&mut doc, 0, day, "[2/2] PRLV SEPA MAIF", -3000 + back);
    }
    let report = find(&doc);
    assert_eq!(report.items.len(), 1);
    assert_eq!(report.items[0].usual, Amount::from_cents(5000));
    assert_eq!(report.items[0].count, 10);
    assert_eq!(report.items[0].operations.len(), 20);
}

#[test]
fn currencies_are_converted_or_left_out() {
    let mut doc = document();
    doc.accounts[1].currency = "CHF".into();
    monthly(&mut doc, 0, 5, "PRLV SEPA NETFLIX.COM", 1000, 12);
    monthly(&mut doc, 1, 9, "SPOTIFY", 2000, 12);
    let report = find(&doc);
    let sum = total(report.items.iter(), "€", None);
    assert_eq!(sum.monthly, Amount::from_cents(1000));
    assert_eq!(
        sum.left_out,
        [("CHF".to_string(), Amount::from_cents(2000))]
    );
    assert_eq!(
        total(report.items.iter(), "CHF", None).monthly,
        Amount::from_cents(2000)
    );
}

#[test]
fn an_expense_is_scheduled_only_once() {
    let mut doc = document();
    monthly(&mut doc, 0, 5, "PRLV SEPA FREE MOBILE", 1599, 14);
    monthly(&mut doc, 0, 5, "PRLV SEPA FREE MOBILE", 899, 14);
    let report = find(&doc);
    assert!(report.items.iter().all(|s| !s.scheduled));
    with_lang(Lang::Fr, || {
        assert!(add_to_scheduler(&mut doc, &report.items, 0, today()).unwrap());
        assert!(!add_to_scheduler(&mut doc, &report.items, 0, today()).unwrap());
    });
    let schedules = scheduler::load(&doc).unwrap().schedules;
    assert_eq!(schedules.len(), 1);
    assert_eq!(schedules[0].next_date, date(2027, 1, 5));
    assert_eq!(schedules[0].amount, Amount::from_cents(-1599));
    // L'autre ligne n'est pas prise pour celle-ci.
    let marks: Vec<bool> = find(&doc).items.iter().map(|s| s.scheduled).collect();
    assert_eq!(marks, [true, false]);
}

#[test]
fn opinions_are_kept_in_the_file() {
    let mut doc = document();
    monthly(&mut doc, 0, 5, "PRLV SEPA BRIOVELO", 1290, 8);
    let s = find(&doc).items.remove(0);
    let mut marks = Marks::default();
    marks.set_ignored(&s, true);
    marks.set_kind(&s, Some(Kind::Insurance));
    marks.save(&mut doc).unwrap();
    // Une échéance de plus : la dépense est toujours reconnue.
    push(&mut doc, 0, date(2026, 12, 6), "PRLV SEPA AUTRE", -100);
    let s = find(&doc).items.remove(0);
    assert!(s.ignored && !s.counts());
    assert_eq!((s.kind, s.kind_chosen), (Kind::Insurance, true));
    let mut marks = Marks::load(&doc);
    marks.set_ignored(&s, false);
    marks.set_kind(&s, None);
    assert_eq!(marks, Marks::default());
    marks.save(&mut doc).unwrap();
    assert!(doc.feature_data.iter().all(|f| f.key != KEY));
}

#[test]
fn opinions_from_two_computers_are_merged() {
    let mut doc = document();
    monthly(&mut doc, 0, 5, "PRLV SEPA NETFLIX.COM", 1000, 8);
    monthly(&mut doc, 0, 9, "PRLV SEPA SPOTIFY", 1100, 8);
    monthly(&mut doc, 0, 14, "PRLV SEPA BASIC-FIT", 2000, 8);
    let items = find(&doc).items;
    let ignoring = |list: &[usize]| {
        let mut doc = doc.clone();
        let mut marks = Marks::default();
        for &i in list {
            marks.set_ignored(&items[i], true);
        }
        marks.save(&mut doc).unwrap();
        doc
    };
    let (base, ours, theirs) = (ignoring(&[0]), ignoring(&[0, 1]), ignoring(&[2]));
    let merged = crate::merge::merge(&base, &ours, &theirs).unwrap();
    let ignored: Vec<bool> = find(&merged.document)
        .items
        .iter()
        .map(|s| s.ignored)
        .collect();
    // 0 rétablie là-bas, 1 ignorée ici, 2 ignorée là-bas.
    assert_eq!(ignored, [false, true, true]);
}

#[test]
fn csv_opens_in_a_spreadsheet() {
    let mut doc = document();
    monthly(&mut doc, 0, 5, "PRLV SEPA NETFLIX.COM", 1349, 12);
    doc.accounts[0].name = "=1+1".into();
    let items = find(&doc).items;
    let fr = with_lang(Lang::Fr, || csv(&doc, items.iter()));
    assert!(fr.starts_with("\u{FEFF}"));
    let line = fr.lines().nth(1).unwrap();
    assert!(line.contains(";13,49;"), "{line}");
    assert!(line.contains("'=1+1"), "{line}");
    assert!(line.contains("2026-12-05"), "{line}");
    let en = with_lang(Lang::En, || csv(&doc, items.iter()));
    assert!(en.lines().nth(1).unwrap().contains(",13.49,"));
}

#[test]
fn future_and_empty_histories() {
    let mut doc = document();
    assert_eq!(find(&doc), Report::default());
    for m in 1..=6 {
        push(
            &mut doc,
            0,
            date(2027, m, 5),
            "PRLV SEPA NETFLIX.COM",
            -1349,
        );
    }
    assert_eq!(find(&doc).items, []);
}
