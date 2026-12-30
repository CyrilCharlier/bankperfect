//! Fichiers de comptes synthétiques et étiquetés pour la recherche
//! d'abonnements. Tout est tiré d'une graine : deux lancements donnent les
//! mêmes fichiers. Aucune donnée réelle.
//!
//! Trois jeux : [`tuning`] a servi à régler le moteur, puis [`second`], écrit
//! d'avance pour le vérifier, a montré ce qui manquait et a rejoint le
//! réglage. [`held_out`] a été écrit ensuite, avec d'autres enseignes, d'autres
//! formes de libellés et d'autres leurres. Au premier passage, il a donné
//! 93,2 % de rappel et 90,5 % de précision ; trois défauts ont ensuite été
//! corrigés (formule annuelle après mensuelle, paiement en trois fois,
//! péages). Pour une mesure vraiment neuve, écrire un nouveau jeu.

use bp_core::model::{Amount, Date, Document, Mode, Operation, StandardMode};
use bp_core::scheduler::add_months;
use bp_core::subscriptions::Cadence;

/// Date de la recherche pour tous les fichiers.
pub fn today() -> Date {
    Date::from_ymd(2026, 12, 20).unwrap()
}

/// Dépense récurrente à retrouver.
pub struct Truth {
    /// Situation illustrée, pour les résultats détaillés.
    pub case: &'static str,
    pub operations: Vec<u64>,
    pub cadence: Cadence,
    pub ended: bool,
    /// Coût mensuel attendu en centimes, si le montant est fixe.
    pub monthly_cents: Option<i64>,
    /// Une hausse de moins d'un an est à signaler.
    pub increase: bool,
}

pub struct Sample {
    pub document: Document,
    pub truths: Vec<Truth>,
}

pub struct World {
    seed: u64,
    uid: u64,
    pub document: Document,
    pub truths: Vec<Truth>,
}

/// Dépense récurrente à écrire dans le fichier.
struct Plan<'a> {
    case: &'static str,
    account: usize,
    mode: StandardMode,
    cadence: Cadence,
    /// Première échéance.
    start: Date,
    /// Pas d'échéance à partir de cette date.
    end: Option<Date>,
    /// Montant (centimes) de l'échéance numéro `n`, datée.
    amount: &'a dyn Fn(usize, Date, &mut World) -> i64,
    label: &'a dyn Fn(usize, Date, &mut World) -> (String, String),
    /// Décalage maximal au hasard, en jours, hors week-ends.
    jitter: i32,
    monthly_cents: Option<i64>,
    increase: bool,
}

impl World {
    fn new(seed: u64) -> Self {
        let mut document = bp_core::manage::new_document("Essai", Amount::ZERO);
        document.accounts[0].name = "Compte courant".into();
        bp_core::manage::add_account(&mut document, "Compte joint", Amount::ZERO);
        bp_core::manage::add_account(&mut document, "Compte suisse", Amount::ZERO);
        document.accounts[2].currency = "CHF".into();
        for a in &mut document.accounts {
            a.operations.clear();
        }
        Self {
            seed: seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1,
            uid: 1,
            document,
            truths: Vec::new(),
        }
    }

    fn next(&mut self) -> u64 {
        self.seed ^= self.seed << 13;
        self.seed ^= self.seed >> 7;
        self.seed ^= self.seed << 17;
        self.seed.wrapping_mul(0x2545_F491_4F6C_DD1D) >> 11
    }

    /// Entier de `lo` à `hi` compris.
    fn int(&mut self, lo: i64, hi: i64) -> i64 {
        lo + (self.next() % (hi - lo + 1) as u64) as i64
    }

    fn chance(&mut self, percent: i64) -> bool {
        self.int(1, 100) <= percent
    }

    fn pick<'a, T: ?Sized>(&mut self, list: &[&'a T]) -> &'a T {
        list[self.next() as usize % list.len()]
    }

    fn push(
        &mut self,
        account: usize,
        date: Date,
        mode: StandardMode,
        payee: &str,
        details: &str,
        cents: i64,
    ) -> u64 {
        let uid = self.uid;
        self.uid += 1;
        self.document.accounts[account].operations.push(Operation {
            uid,
            date,
            mark_date: date,
            tack: Default::default(),
            mode: Mode::Standard(mode),
            payee: payee.into(),
            details: details.into(),
            category: None,
            amount: Amount::from_cents(cents),
            extra: Vec::new(),
        });
        uid
    }

    /// Date de passage : reportée au lundi si l'échéance tombe un week-end.
    fn shifted(&mut self, due: Date, jitter: i32) -> Date {
        let weekday = (due.0 + 5).rem_euclid(7);
        let mut day = due.0;
        if weekday >= 5 && self.chance(85) {
            day += 7 - weekday;
        }
        if jitter > 0 {
            day += self.int(0, i64::from(jitter)) as i32;
        }
        Date(day)
    }

    /// Dates théoriques d'un rythme.
    fn due_dates(cadence: Cadence, start: Date, end: Option<Date>) -> Vec<Date> {
        let day = chrono::Datelike::day(&start.to_naive()) as u8;
        let limit = end.unwrap_or(today()).0.min(today().0);
        (0..)
            .map(|n| match cadence.months() {
                Some(m) => add_months(start, i64::from(m) * n, Some(day)).unwrap(),
                None => Date(start.0 + cadence.days() * n as i32),
            })
            .take_while(|d| d.0 < limit)
            .collect()
    }

    /// Écrit une dépense récurrente et l'ajoute aux réponses attendues.
    fn recurring(&mut self, plan: Plan) -> Vec<u64> {
        let mut operations = Vec::new();
        for (n, due) in Self::due_dates(plan.cadence, plan.start, plan.end)
            .into_iter()
            .enumerate()
        {
            let date = self.shifted(due, plan.jitter);
            if date > today() {
                continue;
            }
            let cents = (plan.amount)(n, due, self);
            let (payee, details) = (plan.label)(n, due, self);
            operations.push(self.push(plan.account, date, plan.mode, &payee, &details, -cents));
        }
        self.truths.push(Truth {
            case: plan.case,
            operations: operations.clone(),
            cadence: plan.cadence,
            ended: plan.end.is_some(),
            monthly_cents: plan.monthly_cents,
            increase: plan.increase,
        });
        operations
    }

    /// Achats irréguliers : un tous les `every` jours en moyenne.
    fn purchases(
        &mut self,
        account: usize,
        mode: StandardMode,
        payees: &[&str],
        every: i64,
        cents: (i64, i64),
    ) {
        let mut day = today().0 - 4 * 365;
        loop {
            day += self.int(1, (2 * every - 1).max(1)) as i32;
            if day > today().0 {
                return;
            }
            let payee = self.pick(payees).to_string();
            let amount = self.int(cents.0, cents.1);
            self.push(account, Date(day), mode, &payee, "", -amount);
        }
    }

    fn finish(mut self) -> Sample {
        for a in &mut self.document.accounts {
            a.operations.sort_by_key(|o| (o.date, o.uid));
        }
        // Une dépense vue une seule fois n'est pas encore récurrente.
        self.truths.retain(|t| t.operations.len() >= 2);
        Sample {
            document: self.document,
            truths: self.truths,
        }
    }
}

fn d(y: i32, m: u32, day: u32) -> Date {
    Date::from_ymd(y, m, day).unwrap()
}

fn month_year(date: Date) -> (u32, i32) {
    let n = date.to_naive();
    (chrono::Datelike::month(&n), chrono::Datelike::year(&n))
}

fn fixed(cents: i64) -> impl Fn(usize, Date, &mut World) -> i64 {
    move |_, _, _| cents
}

/// Prix `list[k].1` à partir de la date `list[k].0`.
fn steps(list: Vec<(Date, i64)>) -> impl Fn(usize, Date, &mut World) -> i64 {
    move |_, date, _| {
        list.iter()
            .rev()
            .find(|(from, _)| *from <= date)
            .map_or(list[0].1, |(_, c)| *c)
    }
}

fn constant(payee: &str) -> impl Fn(usize, Date, &mut World) -> (String, String) {
    let payee = payee.to_string();
    move |_, _, _| (payee.clone(), String::new())
}

// ---------------------------------------------------------------------------
// Jeu de réglage

pub fn tuning(seed: u64) -> Sample {
    use StandardMode::*;
    let mut w = World::new(seed);
    let day = |w: &mut World| w.int(1, 28) as u32;

    // Service connu, référence qui change chaque mois, hausses successives.
    let k = day(&mut w);
    w.recurring(Plan {
        case: "hausses successives",
        account: 0,
        mode: Prelevement,
        cadence: Cadence::Monthly,
        start: d(2023, 1, k),
        end: None,
        amount: &steps(vec![
            (d(2023, 1, 1), 1349),
            (d(2024, 3, 1), 1549),
            (d(2025, 2, 1), 1799),
            (d(2026, 4, 1), 1999),
        ]),
        label: &|_, date, w| {
            let (m, y) = month_year(date);
            (
                format!(
                    "PRLV SEPA NETFLIX.COM {y}{m:02} RUM {}",
                    w.next() % 10_000_000
                ),
                String::new(),
            )
        },
        jitter: 1,
        monthly_cents: Some(1999),
        increase: true,
    });
    // Carte : la date d'achat est dans le libellé.
    let k = day(&mut w);
    w.recurring(Plan {
        case: "date et carte dans le libellé",
        account: 0,
        mode: Carte,
        cadence: Cadence::Monthly,
        start: d(2024, 2, k),
        end: None,
        amount: &fixed(1099),
        label: &|_, date, w| {
            let (m, _) = month_year(date);
            (
                format!(
                    "CB SPOTIFY P{:X} {k:02}/{m:02} CARTE X{}",
                    w.next() % 0xFFFFF,
                    4021
                ),
                String::new(),
            )
        },
        jitter: 2,
        monthly_cents: Some(1099),
        increase: false,
    });
    // Deux lignes mobiles et la box chez le même opérateur.
    let k = day(&mut w);
    for (case, cents, shift) in [
        ("même marchand : box", 3999, 0),
        ("même marchand : mobile 1", 1599, 5),
        ("même marchand : mobile 2", 899, 5),
    ] {
        w.recurring(Plan {
            case,
            account: 0,
            mode: Prelevement,
            cadence: Cadence::Monthly,
            start: d(2023, 3, (k + shift - 1) % 28 + 1),
            end: None,
            amount: &fixed(cents),
            label: &|_, _, w| {
                (
                    format!(
                        "PRLV SEPA FREE {} {}",
                        if cents > 3000 { "TELECOM" } else { "MOBILE" },
                        w.next() % 100_000_000
                    ),
                    String::new(),
                )
            },
            jitter: 1,
            monthly_cents: Some(cents),
            increase: false,
        });
    }
    // Énergie : montant qui suit les saisons.
    let k = day(&mut w);
    w.recurring(Plan {
        case: "montant variable (énergie)",
        account: 1,
        mode: Prelevement,
        cadence: Cadence::Monthly,
        start: d(2023, 5, k),
        end: None,
        amount: &|_, date, w| {
            let (m, _) = month_year(date);
            let winter = [180, 170, 140, 105, 80, 62, 58, 58, 66, 95, 130, 165][m as usize - 1];
            winter * 100 + w.int(-900, 900)
        },
        label: &|_, _, w| {
            (
                format!("PRLV SEPA ENGIE {}", w.next() % 1_000_000_000),
                String::new(),
            )
        },
        jitter: 2,
        monthly_cents: None,
        increase: false,
    });
    // Forfait avec dépassements de temps en temps.
    let k = day(&mut w);
    w.recurring(Plan {
        case: "forfait avec dépassements",
        account: 0,
        mode: Prelevement,
        cadence: Cadence::Monthly,
        start: d(2024, 1, k),
        end: None,
        amount: &|n, _, w| {
            if n % 7 == 3 {
                2099 + w.int(100, 900)
            } else {
                2099
            }
        },
        label: &constant("PRLV SEPA BOUYGUES TELECOM"),
        jitter: 1,
        monthly_cents: None,
        increase: false,
    });
    // Eau, tous les trois mois.
    let k = day(&mut w);
    w.recurring(Plan {
        case: "trimestriel",
        account: 1,
        mode: Prelevement,
        cadence: Cadence::Quarterly,
        start: d(2023, 2, k),
        end: None,
        amount: &|_, _, w| 6200 + w.int(-500, 700),
        label: &constant("PRLV SEPA SUEZ EAU FRANCE"),
        jitter: 2,
        monthly_cents: None,
        increase: false,
    });
    // Fournisseur inconnu, bimestriel.
    let k = day(&mut w);
    w.recurring(Plan {
        case: "bimestriel, inconnu",
        account: 0,
        mode: Prelevement,
        cadence: Cadence::Bimonthly,
        start: d(2024, 1, k),
        end: None,
        amount: &fixed(3400),
        label: &constant("PRLV SEPA VERGERS DU MOULIN"),
        jitter: 1,
        monthly_cents: Some(1700),
        increase: false,
    });
    // Assurance semestrielle.
    let k = day(&mut w);
    w.recurring(Plan {
        case: "semestriel",
        account: 0,
        mode: Prelevement,
        cadence: Cadence::Semiannual,
        start: d(2023, 4, k),
        end: None,
        amount: &steps(vec![(d(2023, 1, 1), 21_400), (d(2025, 4, 1), 22_800)]),
        label: &constant("PRLV SEPA MATMUT ASSURANCE"),
        jitter: 2,
        monthly_cents: Some(3800),
        increase: false,
    });
    // Annuels : deux à quatre occurrences.
    let k = day(&mut w);
    let start = d(2023 + w.int(0, 2) as i32, w.int(1, 11) as u32, k);
    w.recurring(Plan {
        case: "annuel, connu",
        account: 0,
        mode: Carte,
        cadence: Cadence::Annual,
        start,
        end: None,
        amount: &fixed(6990),
        label: &constant("CB AMAZON PRIME FR"),
        jitter: 2,
        monthly_cents: Some(583),
        increase: false,
    });
    let k = day(&mut w);
    let start = d(2023, w.int(1, 11) as u32, k);
    w.recurring(Plan {
        case: "annuel, inconnu",
        account: 0,
        mode: Carte,
        cadence: Cadence::Annual,
        start,
        end: None,
        amount: &fixed(4900),
        label: &constant("CB KIRJOWEB HOSTING"),
        jitter: 1,
        monthly_cents: Some(408),
        increase: false,
    });
    // Loyer par virement, fin de mois.
    w.recurring(Plan {
        case: "loyer en fin de mois",
        account: 1,
        mode: VirementEmis,
        cadence: Cadence::Monthly,
        start: d(2023, 1, 31),
        end: None,
        amount: &steps(vec![(d(2023, 1, 1), 82_000), (d(2026, 7, 1), 83_900)]),
        label: &|_, date, _| {
            let (m, y) = month_year(date);
            (
                "VIR SEPA AGENCE DUVERNOY".into(),
                format!("Loyer {m:02}/{y}"),
            )
        },
        jitter: 0,
        monthly_cents: Some(83_900),
        increase: true,
    });
    // Résiliation.
    let k = day(&mut w);
    w.recurring(Plan {
        case: "résilié",
        account: 0,
        mode: Carte,
        cadence: Cadence::Monthly,
        start: d(2023, 6, k),
        end: Some(d(2025, 9, 1)),
        amount: &fixed(899),
        label: &constant("CB DISNEY PLUS"),
        jitter: 1,
        monthly_cents: Some(899),
        increase: false,
    });
    // Résiliation puis reprise un an plus tard.
    let k = day(&mut w);
    let mut first = w.recurring(Plan {
        case: "reprise après résiliation",
        account: 0,
        mode: Prelevement,
        cadence: Cadence::Monthly,
        start: d(2023, 2, k),
        end: Some(d(2024, 6, 1)),
        amount: &fixed(2490),
        label: &constant("PRLV SEPA FORMALTIS CLUB"),
        jitter: 1,
        monthly_cents: None,
        increase: false,
    });
    first.extend(w.recurring(Plan {
        case: "reprise après résiliation",
        account: 0,
        mode: Prelevement,
        cadence: Cadence::Monthly,
        start: d(2025, 3, k),
        end: None,
        amount: &fixed(2990),
        label: &constant("PRLV SEPA FORMALTIS CLUB"),
        jitter: 1,
        monthly_cents: Some(2990),
        increase: false,
    }));
    w.truths.pop();
    let merged = w.truths.last_mut().unwrap();
    merged.operations = first;
    merged.ended = false;
    merged.monthly_cents = Some(2990);
    // Changement de compte et de libellé.
    let k = day(&mut w);
    let mut first = w.recurring(Plan {
        case: "nouveau compte et nouveau libellé",
        account: 0,
        mode: Prelevement,
        cadence: Cadence::Monthly,
        start: d(2023, 4, k),
        end: Some(d(2025, 5, 1)),
        amount: &fixed(1780),
        label: &constant("PRLV SEPA ORVANIS PROTECT"),
        jitter: 0,
        monthly_cents: None,
        increase: false,
    });
    first.extend(w.recurring(Plan {
        case: "nouveau compte et nouveau libellé",
        account: 1,
        mode: Prelevement,
        cadence: Cadence::Monthly,
        start: d(2025, 5, k),
        end: None,
        amount: &fixed(1780),
        label: &constant("PRLV SEPA GROUPE ORVANIS SA"),
        jitter: 0,
        monthly_cents: Some(1780),
        increase: false,
    }));
    w.truths.pop();
    let merged = w.truths.last_mut().unwrap();
    merged.operations = first;
    merged.ended = false;
    merged.monthly_cents = Some(1780);
    // Échéance manquée, puis doublée et remboursée.
    let k = day(&mut w);
    let ops = w.recurring(Plan {
        case: "échéances manquée, doublée, remboursée",
        account: 0,
        mode: Prelevement,
        cadence: Cadence::Monthly,
        start: d(2024, 3, k),
        end: None,
        amount: &fixed(3250),
        label: &constant("PRLV SEPA TELESECURIA"),
        jitter: 1,
        monthly_cents: Some(3250),
        increase: false,
    });
    let gone = ops[9];
    w.document.accounts[0].operations.retain(|o| o.uid != gone);
    let date = w.document.accounts[0]
        .operations
        .iter()
        .find(|o| o.uid == ops[15])
        .unwrap()
        .date;
    let extra = w.push(
        0,
        Date(date.0 + 2),
        Prelevement,
        "PRLV SEPA TELESECURIA",
        "",
        -3250,
    );
    let back = w.push(
        0,
        Date(date.0 + 9),
        VirementRecu,
        "VIR TELESECURIA REMBOURSEMENT",
        "",
        3250,
    );
    let truth = w.truths.last_mut().unwrap();
    truth.operations.retain(|&o| o != gone);
    truth.operations.extend([extra, back]);
    // Offre de lancement.
    let k = day(&mut w);
    w.recurring(Plan {
        case: "offre de lancement",
        account: 0,
        mode: Carte,
        cadence: Cadence::Monthly,
        start: d(2026, 1, k),
        end: None,
        amount: &steps(vec![(d(2026, 1, 1), 100), (d(2026, 3, 1), 1299)]),
        label: &constant("CB LE MONDE ABONNEMENT"),
        jitter: 1,
        monthly_cents: Some(1299),
        increase: true,
    });
    // Récent : trois prélèvements d'un inconnu.
    let k = day(&mut w).min(18);
    w.recurring(Plan {
        case: "récent, inconnu",
        account: 0,
        mode: Prelevement,
        cadence: Cadence::Monthly,
        start: d(2026, 10, k),
        end: None,
        amount: &fixed(1290),
        label: &constant("PRLV SEPA BRIOVELO"),
        jitter: 0,
        monthly_cents: Some(1290),
        increase: false,
    });
    // Toutes les quatre semaines.
    let start = Date(d(2025, 1, 6).0 + w.int(0, 27) as i32);
    w.recurring(Plan {
        case: "toutes les 4 semaines",
        account: 0,
        mode: Prelevement,
        cadence: Cadence::FourWeekly,
        start,
        end: None,
        amount: &fixed(2999),
        label: &constant("PRLV SEPA BASIC-FIT FRANCE"),
        jitter: 0,
        monthly_cents: Some(3261),
        increase: false,
    });
    // Compte en francs suisses.
    let k = day(&mut w);
    w.recurring(Plan {
        case: "autre devise",
        account: 2,
        mode: Prelevement,
        cadence: Cadence::Monthly,
        start: d(2024, 6, k),
        end: None,
        amount: &fixed(6500),
        label: &constant("SWISSCOM (SCHWEIZ) AG"),
        jitter: 1,
        monthly_cents: Some(6500),
        increase: false,
    });
    // Dépense ventilée sur deux catégories.
    let k = day(&mut w);
    let mut operations = Vec::new();
    for due in World::due_dates(Cadence::Monthly, d(2024, 1, k), None) {
        let date = w.shifted(due, 1);
        if date > today() {
            continue;
        }
        let part = 900 + w.int(0, 500);
        for (i, cents) in [(1, part), (2, 5400 - part)] {
            operations.push(w.push(
                1,
                date,
                Prelevement,
                &format!("[{i}/2] PRLV SEPA MUTUELLE ALTEAS"),
                "(Total: -54,00)",
                -cents,
            ));
        }
    }
    w.truths.push(Truth {
        case: "opération ventilée",
        operations,
        cadence: Cadence::Monthly,
        ended: false,
        monthly_cents: Some(5400),
        increase: false,
    });
    // Abonnement noyé dans les achats du même marchand.
    let k = day(&mut w);
    w.recurring(Plan {
        case: "noyé dans d'autres achats",
        account: 0,
        mode: Carte,
        cadence: Cadence::Monthly,
        start: d(2024, 4, k),
        end: None,
        amount: &fixed(299),
        label: &constant("CB APPLE.COM/BILL ITUNES.COM"),
        jitter: 1,
        monthly_cents: Some(299),
        increase: false,
    });
    w.purchases(0, Carte, &["CB APPLE.COM/BILL ITUNES.COM"], 40, (99, 2999));

    // Leurres.
    w.purchases(
        0,
        Carte,
        &["CB CARREFOUR MARKET", "CB LIDL 1234", "CB MONOPRIX"],
        4,
        (900, 9000),
    );
    w.purchases(
        1,
        Carte,
        &["CB BIOCOOP", "CB PICARD SURGELES"],
        9,
        (1200, 4800),
    );
    w.purchases(0, Carte, &["CB BOULANGERIE DU PORT"], 3, (120, 120));
    w.purchases(0, Carte, &["CB BISTROT DES HALLES"], 11, (1450, 2600));
    w.purchases(0, Carte, &["CB TOTALENERGIES 0412"], 16, (3800, 6900));
    w.purchases(0, Carte, &["CB TABAC DE LA GARE"], 6, (1150, 1150));
    w.purchases(0, Carte, &["DR MARTIN GENERALISTE"], 32, (2650, 3000));
    w.purchases(0, Carte, &["CB COIFF AND CO"], 38, (2500, 2500));
    w.purchases(0, Carte, &["CB CINE LUMIERE"], 30, (1190, 1190));
    w.purchases(0, Carte, &["CB ATELIER ROUVRAY"], 45, (1500, 6000));
    w.purchases(0, RetraitDab, &["RETRAIT DAB 1201"], 14, (4000, 4000));
    // Virements internes, liés ou importés séparément.
    for due in World::due_dates(Cadence::Monthly, d(2023, 1, 3), None) {
        w.push(
            0,
            due,
            VirementEmis,
            "VIR SEPA M DURAND",
            "provision",
            -45_000,
        );
        w.push(
            1,
            Date(due.0 + 1),
            VirementRecu,
            "VIR SEPA M DURAND",
            "provision",
            45_000,
        );
    }
    for due in World::due_dates(Cadence::Monthly, d(2023, 1, 5), None) {
        w.push(
            0,
            due,
            VirementEmis,
            "Transfert vers le compte Livret",
            "",
            -10_000,
        );
    }
    // Relevé de carte à débit différé.
    for due in World::due_dates(Cadence::Monthly, d(2024, 1, 4), None) {
        let cents = w.int(40_000, 90_000);
        w.push(0, due, Prelevement, "DEBIT DIFFERE CARTE 1234", "", -cents);
    }
    w.finish()
}

// ---------------------------------------------------------------------------
// Deuxième jeu

pub fn second(seed: u64) -> Sample {
    use StandardMode::*;
    let mut w = World::new(seed ^ 0xA5A5_0000);
    let day = |w: &mut World| w.int(1, 31) as u32;
    let safe = |y: i32, m: u32, k: u32| Date::from_ymd(y, m, k).unwrap_or(d(y, m, 28));

    // Libellé avec référence en tête, casse et accents variables.
    let k = day(&mut w);
    w.recurring(Plan {
        case: "référence en tête, casse variable",
        account: 0,
        mode: Prelevement,
        cadence: Cadence::Monthly,
        start: safe(2023, 1, k),
        end: None,
        amount: &fixed(2350),
        label: &|n, _, w| {
            let r = w.next() % 100_000_000;
            let name = if n % 2 == 0 {
                "Télésurveillance Norvéa"
            } else {
                "TELESURVEILLANCE NORVEA"
            };
            (format!("Prélèvement {r} {name}"), format!("Mandat {r}"))
        },
        jitter: 2,
        monthly_cents: Some(2350),
        increase: false,
    });
    // Ville du paiement qui change, enseigne inconnue.
    let k = day(&mut w);
    w.recurring(Plan {
        case: "ville variable, inconnu",
        account: 0,
        mode: Carte,
        cadence: Cadence::Monthly,
        start: safe(2024, 5, k),
        end: None,
        amount: &fixed(1450),
        label: &|_, _, w| {
            let city = w.pick(&["AMSTERDAM", "LUXEMBOURG", "DUBLIN"]);
            (
                format!("PAIEMENT CB ZYLOFLIX {city} CARTE 9921"),
                String::new(),
            )
        },
        jitter: 1,
        monthly_cents: Some(1450),
        increase: false,
    });
    // Tiers réduit à « VIR » : seul le détail parle.
    w.recurring(Plan {
        case: "libellé dans le détail",
        account: 1,
        mode: VirementEmis,
        cadence: Cadence::Monthly,
        start: d(2023, 3, 1),
        end: None,
        amount: &steps(vec![(d(2023, 1, 1), 61_000), (d(2025, 3, 1), 62_700)]),
        label: &|_, date, _| {
            let (m, y) = month_year(date);
            ("VIR SEPA".into(), format!("LOYER STUDIO {m:02}{y}"))
        },
        jitter: 0,
        monthly_cents: Some(62_700),
        increase: false,
    });
    // Intermédiaire de paiement : deux services distincts.
    let k = day(&mut w);
    for (case, name, cents, shift) in [
        ("intermédiaire : service 1", "DEEZER", 1199, 0),
        ("intermédiaire : service 2", "LUMATEK", 700, 9),
    ] {
        w.recurring(Plan {
            case,
            account: 0,
            mode: Carte,
            cadence: Cadence::Monthly,
            start: safe(2024, 1, (k + shift - 1) % 28 + 1),
            end: None,
            amount: &fixed(cents),
            label: &|_, _, w| {
                (
                    format!("PAYPAL *{name} {}", w.next() % 10_000_000_000),
                    String::new(),
                )
            },
            jitter: 1,
            monthly_cents: Some(cents),
            increase: false,
        });
    }
    w.purchases(
        0,
        Carte,
        &["PAYPAL *VINTAGIA", "PAYPAL *BRICOLEO"],
        35,
        (700, 6000),
    );
    // Deux contrats au même tarif, à deux jours différents.
    for (case, k) in [
        ("deux contrats identiques (1)", 4),
        ("deux contrats identiques (2)", 19),
    ] {
        w.recurring(Plan {
            case,
            account: 1,
            mode: Prelevement,
            cadence: Cadence::Monthly,
            start: d(2023, 9, k),
            end: None,
            amount: &fixed(1200),
            label: &constant("PRLV SEPA PREVOLIA VIE"),
            jitter: 1,
            monthly_cents: Some(1200),
            increase: false,
        });
    }
    // Téléphone au montant toujours différent.
    let k = day(&mut w);
    w.recurring(Plan {
        case: "montant variable, inconnu",
        account: 0,
        mode: Prelevement,
        cadence: Cadence::Monthly,
        start: safe(2024, 1, k),
        end: None,
        amount: &|_, _, w| 2900 + w.int(-900, 1400),
        label: &constant("PRLV SEPA TELCANOR"),
        jitter: 2,
        monthly_cents: None,
        increase: false,
    });
    // Crédit : échéances constantes puis terminé.
    let k = day(&mut w);
    w.recurring(Plan {
        case: "crédit terminé",
        account: 1,
        mode: Prelevement,
        cadence: Cadence::Monthly,
        start: safe(2023, 1, k),
        end: Some(d(2026, 2, 1)),
        amount: &fixed(21_437),
        label: &|n, _, _| {
            (
                format!("PRLV SEPA CREDIT AUTO DIAC ECH {:02}/36", n + 1),
                String::new(),
            )
        },
        jitter: 1,
        monthly_cents: Some(21_437),
        increase: false,
    });
    // Impôt foncier mensualisé dix mois sur douze.
    let mut operations = Vec::new();
    for due in World::due_dates(Cadence::Monthly, d(2023, 1, 15), None) {
        let (m, y) = month_year(due);
        if m > 10 {
            continue;
        }
        let date = w.shifted(due, 0);
        let cents = 9800 + i64::from(y - 2023) * 400;
        operations.push(w.push(
            1,
            date,
            Prelevement,
            "PRLV DGFIP IMPOT TAXE FONCIERE",
            "",
            -cents,
        ));
    }
    w.truths.push(Truth {
        case: "impôt dix mois sur douze",
        operations,
        cadence: Cadence::Monthly,
        ended: false,
        // Dix échéances par an.
        monthly_cents: Some(9167),
        increase: true,
    });
    // Assurance annuelle, trois hausses, prélèvement.
    let start = safe(2023, w.int(1, 11) as u32, day(&mut w));
    w.recurring(Plan {
        case: "annuel avec hausses",
        account: 0,
        mode: Prelevement,
        cadence: Cadence::Annual,
        start,
        end: None,
        amount: &|n, _, _| 14_200 + 700 * n as i64,
        label: &constant("PRLV SEPA GMF ASSURANCES"),
        jitter: 3,
        monthly_cents: None,
        increase: true,
    });
    // Cotisation annuelle par chèque ou carte, deux occurrences.
    let start = safe(2025, w.int(1, 11) as u32, day(&mut w));
    w.recurring(Plan {
        case: "annuel, deux occurrences annoncées",
        account: 0,
        mode: Carte,
        cadence: Cadence::Annual,
        start,
        end: None,
        amount: &fixed(3500),
        label: &constant("CB COTISATION AMIS DU MUSEE"),
        jitter: 6,
        monthly_cents: Some(292),
        increase: false,
    });
    // Changement de nom sans mot commun.
    let k = w.int(1, 28) as u32;
    let mut first = w.recurring(Plan {
        case: "rachat : nom sans mot commun",
        account: 0,
        mode: Prelevement,
        cadence: Cadence::Monthly,
        start: d(2023, 1, k),
        end: Some(d(2025, 1, 1)),
        amount: &fixed(1890),
        label: &constant("PRLV SEPA HELIOSAT"),
        jitter: 0,
        monthly_cents: None,
        increase: false,
    });
    first.extend(w.recurring(Plan {
        case: "rachat : nom sans mot commun",
        account: 0,
        mode: Prelevement,
        cadence: Cadence::Monthly,
        start: d(2025, 1, k),
        end: None,
        amount: &fixed(1890),
        label: &constant("PRLV SEPA QUANTIVIA MEDIA"),
        jitter: 0,
        monthly_cents: Some(1890),
        increase: false,
    }));
    w.truths.pop();
    let merged = w.truths.last_mut().unwrap();
    merged.operations = first;
    merged.ended = false;
    merged.monthly_cents = Some(1890);
    // Trimestriel avec une échéance manquante.
    let k = w.int(1, 28) as u32;
    let ops = w.recurring(Plan {
        case: "trimestriel, échéance manquante",
        account: 1,
        mode: VirementEmis,
        cadence: Cadence::Quarterly,
        start: d(2023, 1, k),
        end: None,
        amount: &fixed(28_500),
        label: &constant("VIR SEPA SYNDIC RESIDENCE LES TILLEULS"),
        jitter: 4,
        monthly_cents: Some(9500),
        increase: false,
    });
    w.document.accounts[1]
        .operations
        .retain(|o| o.uid != ops[6]);
    w.truths
        .last_mut()
        .unwrap()
        .operations
        .retain(|&o| o != ops[6]);
    // Panier livré chaque semaine, toujours au même prix.
    let start = Date(d(2025, 9, 1).0 + w.int(0, 6) as i32);
    w.recurring(Plan {
        case: "hebdomadaire",
        account: 0,
        mode: Carte,
        cadence: Cadence::Weekly,
        start,
        end: None,
        amount: &fixed(1590),
        label: &constant("CB PANIER ABONNEMENT LEGUMIA"),
        jitter: 0,
        monthly_cents: Some(6913),
        increase: false,
    });
    // Facturé tous les 30 jours, pas à date fixe.
    let mut operations = Vec::new();
    let mut date = d(2025, 1, 9).0 + w.int(0, 20) as i32;
    while date <= today().0 {
        operations.push(w.push(0, Date(date), Carte, "CB VPNOVA", "", -599));
        date += 30;
    }
    w.truths.push(Truth {
        case: "tous les 30 jours",
        operations,
        cadence: Cadence::Monthly,
        ended: false,
        monthly_cents: Some(599),
        increase: false,
    });

    // Leurres nouveaux.
    // Dix séances de kinésithérapeute, une par semaine.
    for i in 0..10 {
        w.push(
            0,
            Date(d(2025, 3, 4).0 + 7 * i),
            Carte,
            "CB SELARL KINE DU PARC",
            "",
            -1613,
        );
    }
    w.purchases(0, Carte, &["CB VETERINAIRE DES LACS"], 70, (4500, 5500));
    w.purchases(0, Carte, &["CB AUCHAN DRIVE"], 7, (6000, 14_000));
    w.purchases(0, Carte, &["CB SNCF INTERNET"], 25, (2900, 2900));
    w.purchases(0, Carte, &["CB PARKING INDIGO"], 9, (350, 350));
    w.purchases(0, Carte, &["CB PIZZA ROMANA"], 28, (2200, 3100));
    w.purchases(0, Carte, &["CB LIBRAIRIE DU CANAL"], 33, (890, 2400));
    w.purchases(0, Carte, &["CB CORDONNERIE VASSEUR"], 200, (1200, 3000));
    w.purchases(1, Carte, &["CB STATION AVIA"], 21, (4000, 7000));
    w.purchases(0, ChequeEmis, &["CHEQUE 0012345"], 60, (2000, 20_000));
    w.purchases(
        0,
        VirementEmis,
        &["VIR SEPA JULIE MERCIER"],
        50,
        (1000, 9000),
    );
    // Cadeaux de Noël : chaque décembre, jamais le même jour ni le même prix.
    for y in 2022..=2025 {
        let (day, cents) = (w.int(5, 22) as u32, w.int(3000, 15_000));
        w.push(0, d(y, 12, day), Carte, "CB JOUETS SERPENTIN", "", -cents);
    }
    // Épargne automatique : de l'argent déplacé, pas dépensé.
    for due in World::due_dates(Cadence::Monthly, d(2023, 1, 6), None) {
        w.push(0, due, VirementEmis, "VIR LIVRET A", "", -15_000);
    }
    w.finish()
}

// ---------------------------------------------------------------------------
// Jeu de vérification

pub fn held_out(seed: u64) -> Sample {
    use StandardMode::*;
    let mut w = World::new(seed ^ 0x5A5A_1234);
    let day = |w: &mut World| w.int(1, 28) as u32;

    // Facturé en dollars : le montant en euros suit le cours.
    let k = day(&mut w);
    w.recurring(Plan {
        case: "facturé en dollars",
        account: 0,
        mode: Carte,
        cadence: Cadence::Monthly,
        start: d(2025, 1, k),
        end: None,
        amount: &|_, _, w| 1900 + w.int(-90, 90),
        label: &|_, _, w| {
            (
                format!(
                    "ACHAT CB NIMBUSDRAW INC {:.2} USD",
                    20.0 + (w.next() % 3) as f64 * 0.01
                ),
                String::new(),
            )
        },
        jitter: 1,
        monthly_cents: None,
        increase: false,
    });
    // Cantine : de septembre à juin, montant selon les jours d'école.
    let mut operations = Vec::new();
    for due in World::due_dates(Cadence::Monthly, d(2023, 9, 8), None) {
        if matches!(month_year(due).0, 7 | 8) {
            continue;
        }
        let date = w.shifted(due, 2);
        let cents = 5600 + 400 * w.int(-3, 3);
        operations.push(w.push(
            1,
            date,
            Prelevement,
            "PRLV SEPA REGIE CANTINE SCOLAIRE",
            "",
            -cents,
        ));
    }
    w.truths.push(Truth {
        case: "cantine, dix mois sur douze",
        operations,
        cadence: Cadence::Monthly,
        ended: false,
        monthly_cents: None,
        increase: false,
    });
    // Contrat auto mensuel et contrat habitation annuel chez le même assureur.
    let k = day(&mut w);
    for (case, cadence, cents, monthly) in [
        ("même assureur : mensuel", Cadence::Monthly, 4310, 4310),
        ("même assureur : annuel", Cadence::Annual, 18_900, 1575),
    ] {
        w.recurring(Plan {
            case,
            account: 0,
            mode: Prelevement,
            cadence,
            start: d(2023, 2, k),
            end: None,
            amount: &fixed(cents),
            label: &|_, _, w| {
                (
                    format!("PRLV SEPA MACIF CONTRAT {:07}", w.next() % 10_000_000),
                    String::new(),
                )
            },
            jitter: 1,
            monthly_cents: Some(monthly),
            increase: false,
        });
    }
    // Don mensuel.
    let k = day(&mut w);
    w.recurring(Plan {
        case: "don mensuel",
        account: 0,
        mode: Prelevement,
        cadence: Cadence::Monthly,
        start: d(2024, 3, k),
        end: None,
        amount: &fixed(1500),
        label: &constant("PRLV SEPA MEDECINS DU MONDE"),
        jitter: 0,
        monthly_cents: Some(1500),
        increase: false,
    });
    // Baisse de tarif négociée.
    let k = day(&mut w);
    w.recurring(Plan {
        case: "baisse de tarif",
        account: 1,
        mode: Prelevement,
        cadence: Cadence::Monthly,
        start: d(2023, 1, k),
        end: None,
        amount: &steps(vec![(d(2023, 1, 1), 4599), (d(2026, 3, 1), 2999)]),
        label: &|_, date, _| {
            let (m, y) = month_year(date);
            (format!("PRLV SFR FACTURE {m:02}/{y}"), String::new())
        },
        jitter: 2,
        monthly_cents: Some(2999),
        increase: false,
    });
    // Formule mensuelle remplacée par une formule annuelle.
    let k = day(&mut w);
    w.recurring(Plan {
        case: "formule mensuelle, puis…",
        account: 0,
        mode: Carte,
        cadence: Cadence::Monthly,
        start: d(2023, 1, k),
        end: Some(d(2024, 9, 1)),
        amount: &fixed(1190),
        label: &constant("CB PIXELARIUM"),
        jitter: 1,
        monthly_cents: Some(1190),
        increase: false,
    });
    w.recurring(Plan {
        case: "…formule annuelle",
        account: 0,
        mode: Carte,
        cadence: Cadence::Annual,
        start: d(2024, 9, k),
        end: None,
        amount: &fixed(11_990),
        label: &constant("CB PIXELARIUM"),
        jitter: 1,
        monthly_cents: Some(999),
        increase: false,
    });
    // Prêt ventilé en capital et intérêts, qui changent chaque mois.
    let k = day(&mut w);
    let mut operations = Vec::new();
    for (n, due) in World::due_dates(Cadence::Monthly, d(2023, 1, k), None)
        .into_iter()
        .enumerate()
    {
        let date = w.shifted(due, 0);
        if date > today() {
            continue;
        }
        let interest = 21_000 - 150 * n as i64;
        for (i, cents) in [(1, 74_320 - interest), (2, interest)] {
            operations.push(w.push(
                1,
                date,
                Prelevement,
                &format!("[{i}/2] ECHEANCE PRET IMMOBILIER 0045{}", 871),
                "(Total: -743,20)",
                -cents,
            ));
        }
    }
    w.truths.push(Truth {
        case: "prêt ventilé",
        operations,
        cadence: Cadence::Monthly,
        ended: false,
        monthly_cents: Some(74_320),
        increase: false,
    });
    // Taxe annuelle en octobre, un peu plus chère chaque année.
    w.recurring(Plan {
        case: "taxe annuelle",
        account: 1,
        mode: Prelevement,
        cadence: Cadence::Annual,
        start: d(2023, 10, 16),
        end: None,
        amount: &|n, _, _| 98_000 + 2700 * n as i64,
        label: &constant("PRLV SEPA DIRECTION GENERALE DES FINANCES PUBLIQUES"),
        jitter: 6,
        monthly_cents: None,
        increase: true,
    });
    // Garde d'enfant par virement, heures variables.
    w.recurring(Plan {
        case: "salaire de garde variable",
        account: 1,
        mode: VirementEmis,
        cadence: Cadence::Monthly,
        start: d(2024, 9, 30),
        end: None,
        amount: &|_, _, w| 48_000 + 850 * w.int(-6, 6),
        label: &constant("VIR INST NOUNOU LAURENCE PETIT"),
        jitter: 2,
        monthly_cents: None,
        increase: false,
    });
    // Trimestriel résilié.
    let k = day(&mut w);
    w.recurring(Plan {
        case: "trimestriel résilié",
        account: 0,
        mode: Prelevement,
        cadence: Cadence::Quarterly,
        start: d(2023, 1, k),
        end: Some(d(2025, 8, 1)),
        amount: &fixed(5400),
        label: &constant("PRLV SEPA REVUE HORIZONS ED"),
        jitter: 2,
        monthly_cents: Some(1800),
        increase: false,
    });
    // Même enseigne, libellé tronqué autrement par la nouvelle banque.
    let k = day(&mut w);
    let mut first = w.recurring(Plan {
        case: "autre banque, autre format",
        account: 0,
        mode: Prelevement,
        cadence: Cadence::Monthly,
        start: d(2023, 6, k),
        end: Some(d(2025, 11, 1)),
        amount: &steps(vec![(d(2023, 6, 1), 2700), (d(2025, 1, 1), 2850)]),
        label: &constant("PRELEVEMENT DE VERTIGO ESCALADE LYON"),
        jitter: 1,
        monthly_cents: None,
        increase: false,
    });
    first.extend(w.recurring(Plan {
        case: "autre banque, autre format",
        account: 1,
        mode: Prelevement,
        cadence: Cadence::Monthly,
        start: d(2025, 11, k),
        end: None,
        amount: &fixed(2850),
        label: &constant("SEPA VERTIGO ESC"),
        jitter: 1,
        monthly_cents: Some(2850),
        increase: false,
    }));
    w.truths.pop();
    let merged = w.truths.last_mut().unwrap();
    merged.operations = first;
    merged.ended = false;
    merged.monthly_cents = Some(2850);
    // Hébergeur en francs suisses, tous les six mois.
    let k = day(&mut w);
    w.recurring(Plan {
        case: "semestriel, autre devise",
        account: 2,
        mode: Carte,
        cadence: Cadence::Semiannual,
        start: d(2023, 3, k),
        end: None,
        amount: &fixed(4200),
        label: &constant("ALPENSERVER HOSTING GMBH ZUERICH"),
        jitter: 2,
        monthly_cents: Some(700),
        increase: false,
    });

    // Leurres.
    // Cantine d'entreprise : presque chaque jour, même prix.
    w.purchases(0, Carte, &["CB ELIOR RESTAURATION"], 2, (780, 780));
    // Marché, péage, laverie.
    w.purchases(0, Carte, &["CB PRIMEUR DU COURS"], 7, (900, 3500));
    w.purchases(0, Carte, &["CB APRR AUTOROUTE"], 20, (1240, 1240));
    w.purchases(0, Carte, &["CB LAVERIE BLANCHE"], 10, (450, 450));
    w.purchases(0, Carte, &["CB AMAZON EU SARL"], 8, (700, 12_000));
    w.purchases(0, Carte, &["CB LEROY MERLIN"], 50, (1200, 20_000));
    w.purchases(0, Carte, &["CB PHARMACIE DU MARCHE"], 24, (500, 4500));
    w.purchases(0, Carte, &["CB GAMELUX STORE"], 60, (999, 5999));
    w.purchases(0, Carte, &["CB UBER EATS PARIS"], 13, (1500, 4500));
    w.purchases(1, Carte, &["CB BARBIER MARCEL"], 34, (2200, 2200));
    w.purchases(
        0,
        VirementEmis,
        &["VIR SEPA THOMAS ROYER"],
        45,
        (2000, 2000),
    );
    w.purchases(0, RetraitDab, &["RETRAIT DAB PLACE 0044"], 17, (6000, 6000));
    // Achat payé en trois fois : une dépense étalée, pas un abonnement.
    for i in 0..3 {
        let due = add_months(d(2025, 5, 12), i, None).unwrap();
        w.push(0, due, Carte, "CB CANAPELIA 3X", "", -23_300);
    }
    // Vacances chaque été, à des dates et des prix différents.
    for y in 2023..=2026 {
        let (day, cents) = (w.int(1, 28) as u32, w.int(35_000, 120_000));
        w.push(1, d(y, 7, day), Carte, "CB CAMPING DES PINS", "", -cents);
    }
    // Remboursement à un proche, puis virement vers le compte joint.
    for due in World::due_dates(Cadence::Monthly, d(2023, 1, 28), None) {
        w.push(
            0,
            due,
            VirementEmis,
            "VIR COMPTE JOINT",
            "budget commun",
            -80_000,
        );
        w.push(
            1,
            due,
            VirementRecu,
            "VIR RECU M ROYER",
            "budget commun",
            80_000,
        );
    }
    w.finish()
}
