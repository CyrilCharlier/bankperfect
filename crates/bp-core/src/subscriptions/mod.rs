//! Recherche des dépenses récurrentes : abonnements, factures, assurances,
//! loyers, crédits et impôts.
//!
//! La recherche se fait en quatre temps, sans réglage :
//!
//! 1. **libellés** ([`label`]) : chaque opération est ramenée à un marchand,
//!    sans préfixe bancaire, date, référence ni numéro de carte ; les parts
//!    d'une ventilation redeviennent une seule dépense ;
//! 2. **séries** ([`series`]) : chez chaque marchand, on cherche la meilleure
//!    chaîne d'opérations espacées d'une période (de la semaine à l'année),
//!    puis la suivante parmi les opérations restantes : deux abonnements chez
//!    le même marchand sortent séparément ;
//! 3. **raccords** : une série qui prend la suite d'une autre (nouveau
//!    libellé, nouveau compte, reprise après résiliation) la prolonge ;
//! 4. **description** : nature, montant actuel, hausses, état, échéancier.
//!
//! Une série est retenue quand sa *preuve* dépasse [`THRESHOLD`]. La preuve
//! s'additionne : ponctualité comparée au hasard, montant identique, enseigne
//! connue, prélèvement… et se retranche : échéance manquée, achats semblables
//! intercalés, commerce de tous les jours. La confiance affichée en découle.
//!
//! Banc d'essai : `cargo run --release -p bp-core --example
//! subscriptions_eval`.

mod label;
mod series;
mod store;
#[cfg(test)]
mod tests;

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicUsize, Ordering};

use crate::categorize::generics_by_category;
use crate::categorize::taxonomy;
use crate::categorize::text::Nature;
use crate::currencies::Rates;
use crate::export::{ExportOptions, ExportValue, csv_text};
use crate::i18n::Lang;
use crate::model::{Amount, Date, Document, Mode, Operation, StandardMode};
use crate::quotes::iso_currency;
use crate::scheduler::{self, Period, PeriodUnit, Postpone, Schedule};
use crate::split::{self, SISTER_ACCOUNT_KEY};
use crate::tr;
use crate::view::payee_without_ventilation;
use label::{Merchant, PayeeText};
use series::{Chain, Point};

pub(crate) use store::merge_marks;
pub use store::{KEY, Mark, Marks};

/// Preuve à partir de laquelle une série est retenue.
const THRESHOLD: f64 = 5.0;
/// Preuve minimale d'un morceau de série qui attend un raccord.
const FRAGMENT: f64 = 1.0;
/// Preuve retirée aux commerces de tous les jours.
const HABIT: f64 = -6.0;
/// Séries cherchées chez un même marchand.
const MAX_PER_FAMILY: usize = 12;
/// Opérations par lot de travail.
const CHUNK: usize = 8_192;

/// Rythme d'une dépense.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub enum Cadence {
    Weekly,
    Biweekly,
    FourWeekly,
    Monthly,
    Bimonthly,
    Quarterly,
    Semiannual,
    Annual,
}

impl Cadence {
    pub const ALL: [Cadence; 8] = [
        Self::Weekly,
        Self::Biweekly,
        Self::FourWeekly,
        Self::Monthly,
        Self::Bimonthly,
        Self::Quarterly,
        Self::Semiannual,
        Self::Annual,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Weekly => tr!("Hebdomadaire"),
            Self::Biweekly => tr!("Toutes les 2 semaines"),
            Self::FourWeekly => tr!("Toutes les 4 semaines"),
            Self::Monthly => tr!("Mensuel"),
            Self::Bimonthly => tr!("Bimestriel"),
            Self::Quarterly => tr!("Trimestriel"),
            Self::Semiannual => tr!("Semestriel"),
            Self::Annual => tr!("Annuel"),
        }
    }

    /// Nombre de mois, pour les rythmes calés sur le calendrier.
    pub fn months(self) -> Option<u32> {
        match self {
            Self::Weekly | Self::Biweekly | Self::FourWeekly => None,
            Self::Monthly => Some(1),
            Self::Bimonthly => Some(2),
            Self::Quarterly => Some(3),
            Self::Semiannual => Some(6),
            Self::Annual => Some(12),
        }
    }

    /// Durée en jours, arrondie.
    pub fn days(self) -> i32 {
        self.exact_days().round() as i32
    }

    fn exact_days(self) -> f64 {
        match self {
            Self::Weekly => 7.0,
            Self::Biweekly => 14.0,
            Self::FourWeekly => 28.0,
            _ => 365.25 / 12.0 * f64::from(self.months().unwrap_or(1)),
        }
    }

    /// Échéances par an.
    fn per_year(self) -> f64 {
        match self.months() {
            Some(m) => 12.0 / f64::from(m),
            None => 365.25 / self.exact_days(),
        }
    }

    /// Retard toléré avant de dire qu'une échéance manque.
    fn grace(self) -> i32 {
        match self {
            Self::Weekly => 4,
            Self::Biweekly => 6,
            Self::FourWeekly => 8,
            Self::Monthly => 10,
            Self::Bimonthly => 15,
            Self::Quarterly => 20,
            Self::Semiannual => 30,
            Self::Annual => 45,
        }
    }

    pub fn period(self) -> Period {
        let (every, unit) = match self {
            Self::Weekly => (1, PeriodUnit::Weeks),
            Self::Biweekly => (2, PeriodUnit::Weeks),
            Self::FourWeekly => (4, PeriodUnit::Weeks),
            Self::Annual => (1, PeriodUnit::Years),
            _ => (self.months().unwrap_or(1), PeriodUnit::Months),
        };
        Period { every, unit }
    }
}

/// Nature d'une dépense récurrente.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub enum Kind {
    /// Service qu'on peut résilier : télécoms, médias, logiciels, sport,
    /// transports en commun, frais de compte…
    Subscription,
    /// Énergie et eau.
    Utilities,
    /// Loyer et charges.
    Housing,
    Insurance,
    Loan,
    Tax,
    /// Cantine, garde, dons, pension… et tout ce qui n'a pas été reconnu.
    Other,
}

impl Kind {
    pub const ALL: [Kind; 7] = [
        Self::Subscription,
        Self::Utilities,
        Self::Housing,
        Self::Insurance,
        Self::Loan,
        Self::Tax,
        Self::Other,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Subscription => tr!("Abonnement"),
            Self::Utilities => tr!("Énergie et eau"),
            Self::Housing => tr!("Loyer et charges"),
            Self::Insurance => tr!("Assurance"),
            Self::Loan => tr!("Crédit"),
            Self::Tax => tr!("Impôts"),
            Self::Other => tr!("Autre dépense régulière"),
        }
    }
}

/// État d'une dépense récurrente à la date des dernières opérations connues.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Status {
    Active,
    /// La dernière échéance attendue n'est pas passée.
    Late,
    /// Plus rien depuis au moins deux échéances : sans doute résiliée.
    Ended,
}

/// Changement de tarif.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PriceChange {
    /// Première échéance au nouveau tarif.
    pub date: Date,
    pub from: Amount,
    pub to: Amount,
}

impl PriceChange {
    pub fn is_increase(&self) -> bool {
        self.to > self.from
    }

    /// Variation en pourcentage de l'ancien tarif.
    pub fn percent(&self) -> f64 {
        if self.from.0 == 0 {
            return 0.0;
        }
        (self.to.0 - self.from.0) as f64 * 100.0 / self.from.0 as f64
    }
}

/// Ce qui a fait retenir la dépense, pour l'expliquer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Evidence {
    /// Intervalles réguliers, parmi [`Subscription::count`] − 1.
    pub on_time: usize,
    pub missed: usize,
    /// Enseigne ou service reconnu par le dictionnaire.
    pub known_merchant: bool,
    pub direct_debit: bool,
    /// Le libellé parle d'abonnement, de cotisation, de forfait…
    pub announced: bool,
}

/// Dépense récurrente. Les montants sont positifs, dans la devise du compte.
#[derive(Debug, Clone, PartialEq)]
pub struct Subscription {
    /// Marchand (mots normalisés), pour retrouver ce que l'utilisateur en a dit.
    pub family: String,
    /// Libellé lisible de la dernière opération.
    pub label: String,
    /// Libellé brut de la dernière opération.
    pub payee: String,
    pub details: String,
    pub kind: Kind,
    /// Nature choisie par l'utilisateur.
    pub kind_chosen: bool,
    pub cadence: Cadence,
    pub status: Status,
    /// Compte de la dernière opération (index réel).
    pub account: usize,
    pub currency: String,
    pub mode: Mode,
    pub category: Option<u32>,
    /// Identifiants des opérations, par date (toutes les parts d'une
    /// ventilation y sont), doublons et remboursements compris.
    pub operations: Vec<u64>,
    /// Nombre d'échéances.
    pub count: usize,
    pub first: Date,
    pub last: Date,
    /// Prochaine échéance attendue après la dernière (`None` si arrêtée).
    pub next: Option<Date>,
    /// Jour habituel du mois (31 : fin de mois).
    pub day: Option<u8>,
    /// Dernier montant.
    pub amount: Amount,
    /// Montant qui varie d'une échéance à l'autre (énergie, hors forfait).
    pub variable: bool,
    /// Montant habituel : le tarif actuel, ou la moyenne de l'année écoulée
    /// s'il varie.
    pub usual: Amount,
    /// Coût ramené au mois et projection sur un an, d'après [`Self::usual`].
    pub monthly: Amount,
    pub annual: Amount,
    /// Total payé depuis le début, doublons compris, remboursements déduits.
    pub paid: Amount,
    /// Changements de tarif, du plus ancien au plus récent.
    pub changes: Vec<PriceChange>,
    /// Prélèvements en double.
    pub duplicates: usize,
    pub refunds: usize,
    /// Interruptions : dernière échéance avant, première après.
    pub pauses: Vec<(Date, Date)>,
    /// Entre 0 et 1.
    pub confidence: f32,
    pub evidence: Evidence,
    /// Déjà dans l'échéancier.
    pub scheduled: bool,
    /// Masquée par l'utilisateur.
    pub ignored: bool,
    /// Date jusqu'à laquelle les opérations du compte sont connues.
    known_until: Date,
}

impl Subscription {
    pub fn is_ended(&self) -> bool {
        self.status == Status::Ended
    }

    /// Dernier changement de tarif s'il a moins d'un an.
    pub fn recent_change(&self) -> Option<PriceChange> {
        self.changes
            .last()
            .copied()
            .filter(|c| c.date.0 > self.known_until.0 - 366)
    }

    /// Hausse de tarif de moins d'un an (dépense toujours en cours).
    pub fn increase(&self) -> Option<PriceChange> {
        self.recent_change()
            .filter(|c| c.is_increase() && !self.is_ended())
    }

    /// Compte-t-elle dans les totaux ?
    pub fn counts(&self) -> bool {
        !self.ignored && !self.is_ended()
    }
}

/// Résultat d'une recherche.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Report {
    /// En cours d'abord, puis par coût mensuel décroissant.
    pub items: Vec<Subscription>,
    /// Dernière opération connue (au plus aujourd'hui).
    pub known_until: Option<Date>,
    /// Nombre d'opérations examinées.
    pub examined: usize,
}

/// Somme de coûts mensuels, convertie dans une devise.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Total {
    pub monthly: Amount,
    pub annual: Amount,
    pub count: usize,
    /// Devises sans cours connu, laissées hors du total : (devise, coût
    /// mensuel).
    pub left_out: Vec<(String, Amount)>,
}

/// Convertit un montant entre deux devises de compte (`€`, `$`, `CHF`…).
pub fn convert(amount: Amount, from: &str, to: &str, rates: Option<&Rates>) -> Option<Amount> {
    let (from, to) = (iso_currency(from), iso_currency(to));
    if from == to {
        return Some(amount);
    }
    let value = rates?.convert(amount.as_f64(), &from, &to)?;
    Some(Amount((value * Amount::SCALE as f64).round() as i64))
}

/// Total des dépenses en cours et non masquées de `items`, dans `currency`.
pub fn total<'a>(
    items: impl Iterator<Item = &'a Subscription>,
    currency: &str,
    rates: Option<&Rates>,
) -> Total {
    let mut out = Total::default();
    for s in items.filter(|s| s.counts()) {
        out.count += 1;
        match (
            convert(s.monthly, &s.currency, currency, rates),
            convert(s.annual, &s.currency, currency, rates),
        ) {
            (Some(monthly), Some(annual)) => {
                out.monthly = out.monthly + monthly;
                out.annual = out.annual + annual;
            }
            _ => match out.left_out.iter_mut().find(|(c, _)| *c == s.currency) {
                Some((_, sum)) => *sum = *sum + s.monthly,
                None => out.left_out.push((s.currency.clone(), s.monthly)),
            },
        }
    }
    out
}

// ---------------------------------------------------------------------------
// Lecture des opérations

/// Dépense ou remboursement, prêt pour la recherche.
#[derive(Debug, Clone, Copy)]
struct Entry {
    date: i32,
    amount: i64,
    signature: u32,
    account: u32,
    line: u32,
    nature: Option<Nature>,
}

/// Résultat d'un lot : signatures locales et opérations.
#[derive(Default)]
struct Batch {
    signatures: Vec<String>,
    entries: Vec<Entry>,
    /// Parts de ventilation, à réunir ensuite.
    parts: Vec<Entry>,
}

fn nature_of(from_label: Option<Nature>, mode: &Mode) -> Option<Nature> {
    from_label.or_else(|| Nature::from_label("", Some(mode)))
}

/// Dépense qui ne peut pas être un abonnement : transfert entre comptes du
/// fichier, retrait, titre.
fn is_out_of_scope(op: &Operation) -> bool {
    op.amount.0 == 0
        || matches!(
            op.mode,
            Mode::Standard(StandardMode::RetraitDab | StandardMode::Titre)
        )
        || split::transfer_direction(&op.payee).is_some()
        || op.extra(SISTER_ACCOUNT_KEY).is_some_and(|v| !v.is_empty())
}

/// Texte du tiers, sans le préfixe de l'échéancier ni celui de ventilation.
fn bare_payee(payee: &str) -> &str {
    let payee = payee.strip_prefix(scheduler::AUTO_PREFIX).unwrap_or(payee);
    payee_without_ventilation(payee).trim_start()
}

/// Position « [i/N] » d'une part de ventilation.
fn is_part(payee: &str) -> bool {
    payee
        .strip_prefix('[')
        .and_then(|p| p.split_once(']'))
        .and_then(|(inside, _)| inside.split_once('/'))
        .is_some_and(|(i, n)| i.parse::<u32>().is_ok() && n.parse::<u32>().is_ok())
}

/// Lit un lot d'opérations. Les libellés identiques ne sont analysés qu'une
/// fois.
fn read_batch(
    document: &Document,
    account: usize,
    lines: std::ops::Range<usize>,
    today: i32,
    lang: Lang,
) -> Batch {
    enum Known {
        Signature(u32),
        Details(Option<String>),
        Nothing,
    }
    let mut out = Batch::default();
    let mut ids: HashMap<String, u32> = HashMap::new();
    let mut payees: HashMap<&str, (Known, Option<Nature>)> = HashMap::new();
    let mut details: HashMap<&str, Option<u32>> = HashMap::new();
    let mut intern = |text: String, signatures: &mut Vec<String>| -> u32 {
        *ids.entry(text).or_insert_with_key(|text| {
            signatures.push(text.clone());
            signatures.len() as u32 - 1
        })
    };
    for line in lines {
        let op = &document.accounts[account].operations[line];
        if op.date.0 > today || is_out_of_scope(op) {
            continue;
        }
        let payee = bare_payee(&op.payee);
        let (known, from_label) = payees.entry(payee).or_insert_with(|| {
            let known = match label::payee_text(payee, lang) {
                PayeeText::Useful(text) => Known::Signature(intern(text, &mut out.signatures)),
                PayeeText::Useless(fallback) => Known::Details(fallback),
                PayeeText::CardStatement => Known::Nothing,
            };
            (known, Nature::from_label(payee, None))
        });
        let nature = nature_of(*from_label, &op.mode);
        if nature == Some(Nature::Withdrawal) {
            continue;
        }
        let signature = match known {
            Known::Signature(id) => Some(*id),
            Known::Nothing => None,
            Known::Details(fallback) => {
                let found = *details.entry(op.details.as_str()).or_insert_with(|| {
                    label::details_text(&op.details, lang)
                        .map(|text| intern(text, &mut out.signatures))
                });
                found.or_else(|| {
                    fallback
                        .clone()
                        .map(|text| intern(text, &mut out.signatures))
                })
            }
        };
        let Some(signature) = signature else {
            continue;
        };
        let entry = Entry {
            date: op.date.0,
            amount: op.amount.0,
            signature,
            account: account as u32,
            line: line as u32,
            nature,
        };
        if op.payee.starts_with('[') && is_part(&op.payee) {
            out.parts.push(entry);
        } else {
            out.entries.push(entry);
        }
    }
    out
}

/// Exécute `work` pour chaque rang de `0..count`, sur plusieurs fils quand
/// cela en vaut la peine ; les résultats gardent l'ordre des rangs.
fn parallel<T: Send>(count: usize, threads: usize, work: impl Fn(usize) -> T + Sync) -> Vec<T> {
    if threads < 2 || count < 2 {
        return (0..count).map(work).collect();
    }
    let next = AtomicUsize::new(0);
    let mut out: Vec<(usize, T)> = std::thread::scope(|scope| {
        let handles: Vec<_> = (0..threads.min(count))
            .map(|_| {
                scope.spawn(|| {
                    let mut done = Vec::new();
                    loop {
                        let i = next.fetch_add(1, Ordering::Relaxed);
                        if i >= count {
                            return done;
                        }
                        done.push((i, work(i)));
                    }
                })
            })
            .collect();
        handles
            .into_iter()
            .flat_map(|h| h.join().expect("recherche d'abonnements"))
            .collect()
    });
    out.sort_unstable_by_key(|(i, _)| *i);
    out.into_iter().map(|(_, t)| t).collect()
}

// ---------------------------------------------------------------------------
// Nature d'une dépense

/// Ce qu'une catégorie générique dit d'une dépense régulière.
enum Meaning {
    /// Se paie presque toujours par abonnement.
    Service(Kind),
    /// Peut revenir régulièrement, sans plus.
    Possible(Kind),
    /// Achats de tous les jours.
    Habit,
    /// Argent déplacé, pas dépensé.
    Excluded,
}

fn meaning(slug: &str) -> Meaning {
    use Meaning::*;
    match slug {
        "logement.energie" | "logement.eau" => Service(Kind::Utilities),
        "logement.loyer" | "logement.charges" => Service(Kind::Housing),
        "logement.assurance" | "transports.assurance" | "sante.mutuelle" | "banque.assurances" => {
            Service(Kind::Insurance)
        }
        "logement.credit" | "transports.credit" | "banque.credit" => Service(Kind::Loan),
        "logement.services" | "transports.commun" | "loisirs.sports" | "banque.frais" => {
            Service(Kind::Subscription)
        }
        "enfants.garde" | "enfants.ecole" | "enfants.activites" | "divers.dons" => {
            Service(Kind::Other)
        }
        "loisirs.culture" | "loisirs.jeux" | "loisirs" | "transports" => {
            Possible(Kind::Subscription)
        }
        "logement" => Possible(Kind::Housing),
        "sante" | "banque" | "enfants" | "divers" => Possible(Kind::Other),
        "banque.retraits" => Excluded,
        _ => match taxonomy::parent_slug(slug) {
            "abonnements" => Service(Kind::Subscription),
            "impots" => Service(Kind::Tax),
            "epargne" | "virements" => Excluded,
            "alimentation" | "transports" | "shopping" | "loisirs" | "vacances" | "sante"
            | "divers" | "logement" | "enfants" => Habit,
            _ => Possible(Kind::Other),
        },
    }
}

/// Jugement sur une série avant même d'en regarder les dates.
struct Profile {
    /// `None` : ce n'est pas une dépense (épargne, virement interne).
    kind: Option<Kind>,
    /// Aucun indice sur la nature.
    unknown: bool,
    /// Commerce de tous les jours, sans rien qui annonce un abonnement : un
    /// rendez-vous chaque semaine n'y est qu'une habitude.
    habit: bool,
    /// Preuve apportée ou retirée.
    prior: f64,
    evidence: Evidence,
}

/// Contexte partagé par toutes les recherches.
struct Context<'a> {
    document: &'a Document,
    entries: &'a [Entry],
    merchants: &'a [Option<Merchant>],
    categories: &'a HashMap<u32, (&'static str, f32)>,
}

impl Context<'_> {
    fn operation(&self, id: u32) -> &Operation {
        let e = &self.entries[id as usize];
        &self.document.accounts[e.account as usize].operations[e.line as usize]
    }

    fn profile(&self, id: u32) -> Profile {
        let entry = &self.entries[id as usize];
        let op = self.operation(id);
        let merchant = self.merchants[entry.signature as usize];
        let chosen = op
            .category
            .and_then(|c| self.categories.get(&c))
            .filter(|(_, score)| *score >= 0.6)
            .map(|(slug, _)| meaning(slug));
        let announced = label::announces(&op.payee) || label::announces(&op.details);
        let direct_debit = entry.nature == Some(Nature::DirectDebit);
        let mut prior = match entry.nature {
            Some(Nature::DirectDebit) => 1.5,
            Some(Nature::Card) => -0.5,
            Some(Nature::Cheque) => -1.0,
            _ => 0.0,
        };
        if label::is_instalment(&op.payee) {
            prior += HABIT;
        }
        if announced {
            prior += 2.5;
        }
        let known = merchant.map(|m| (meaning(m.slug), m.strong));
        let habit = match (announced, direct_debit) {
            // Carte annuelle d'un musée, d'un cinéma…
            (true, _) => 0.0,
            (_, true) => -2.0,
            _ => HABIT,
        };
        let (kind, extra, known_merchant) = match (known, chosen) {
            (Some((Meaning::Excluded, true)), _) => (None, 0.0, false),
            (Some((Meaning::Service(kind), strong)), chosen) => {
                let kind = match chosen {
                    // Un mot ambigu ne contredit pas l'utilisateur.
                    Some(Meaning::Service(k)) if !strong => k,
                    _ => kind,
                };
                (Some(kind), if strong { 2.5 } else { 1.2 }, strong)
            }
            (_, Some(Meaning::Excluded)) => (None, 0.0, false),
            (_, Some(Meaning::Service(kind))) => (Some(kind), 1.5, false),
            (Some((Meaning::Habit, _)), _) | (None, Some(Meaning::Habit)) => {
                (Some(Kind::Other), habit, false)
            }
            (Some((Meaning::Possible(kind), _)), _) | (_, Some(Meaning::Possible(kind))) => {
                (Some(kind), 0.0, false)
            }
            (Some((Meaning::Excluded, false)), _) => (Some(Kind::Other), 0.0, false),
            (None, None) => {
                return Profile {
                    kind: Some(if announced {
                        Kind::Subscription
                    } else {
                        Kind::Other
                    }),
                    unknown: !announced,
                    habit: false,
                    prior,
                    evidence: Evidence {
                        direct_debit,
                        announced,
                        ..Evidence::default()
                    },
                };
            }
        };
        prior += extra;
        Profile {
            kind,
            unknown: false,
            habit: extra == HABIT,
            prior,
            evidence: Evidence {
                known_merchant,
                direct_debit,
                announced,
                ..Evidence::default()
            },
        }
    }
}

// ---------------------------------------------------------------------------
// Séries

/// Série trouvée chez un marchand.
#[derive(Debug, Clone)]
struct Track {
    family: u32,
    cadence: Cadence,
    /// Preuve tirée des dates et des montants.
    score: f64,
    points: Vec<Point>,
}

impl Track {
    fn first(&self) -> &Point {
        &self.points[0]
    }

    fn last(&self) -> &Point {
        &self.points[self.points.len() - 1]
    }

    fn total(&self, context: &Context) -> f64 {
        self.score + context.profile(self.last().id).prior
    }
}

/// Séries d'une famille, de la plus nette à la plus faible ; les morceaux
/// trop minces pour être retenus seuls attendent un raccord.
fn tracks_of(context: &Context, family: u32, mut points: Vec<Point>) -> Vec<Track> {
    points.sort_unstable_by_key(|p| (p.date, p.amount, p.id));
    let Some(profile) = points.last().map(|p| context.profile(p.id)) else {
        return Vec::new();
    };
    let flexible = profile.evidence.direct_debit
        || (!profile.unknown
            && matches!(
                profile.kind,
                Some(Kind::Utilities | Kind::Subscription | Kind::Tax | Kind::Housing)
            ));
    let mut out: Vec<Track> = Vec::new();
    while out.len() < MAX_PER_FAMILY {
        let Some(Chain {
            cadence,
            score,
            points: chain,
        }) = series::best_chain(&points, flexible, !profile.habit)
        else {
            break;
        };
        let taken: HashSet<usize> = chain.iter().copied().collect();
        let track = Track {
            family,
            cadence,
            score,
            points: chain.iter().map(|&i| points[i]).collect(),
        };
        if track.total(context) < THRESHOLD && score < FRAGMENT {
            break;
        }
        let strong = track.total(context) >= THRESHOLD;
        out.push(track);
        let mut i = 0;
        points.retain(|_| {
            i += 1;
            !taken.contains(&(i - 1))
        });
        if !strong && out.len() > 3 {
            break;
        }
    }
    out
}

/// Peut-on prolonger `a` par `b`, qui commence après ? Rend la preuve qu'il
/// s'agit de la même dépense.
fn continuation(context: &Context, names: &[String], a: &Track, b: &Track) -> Option<f64> {
    let (end, start) = (a.last(), b.first());
    if a.cadence != b.cadence || start.date <= end.date {
        return None;
    }
    let ratio = (start.amount as f64 / end.amount as f64).ln().abs();
    let gap = start.date - end.date;
    let period = a.cadence.days();
    if a.family == b.family {
        // Reprise chez le même marchand, avec un tarif comparable.
        let limit = (3 * 366).max(3 * period);
        return (ratio <= 0.55 && gap <= limit).then_some(0.5);
    }
    if gap > 2 * period + period / 3 {
        return None;
    }
    let delta = series::handover(end, start, a.cadence).abs();
    if delta > (period / 4).min(12) {
        return None;
    }
    let shares_name = names[end.signature as usize].split(' ').any(|w| {
        w.len() >= 4
            && !label::is_generic(w)
            && names[start.signature as usize].split(' ').any(|x| x == w)
    });
    let slug = |p: &Point| {
        context.merchants[p.signature as usize]
            .filter(|m| m.strong && matches!(meaning(m.slug), Meaning::Service(_)))
            .map(|m| m.slug)
    };
    let same_service = slug(end).is_some() && slug(end) == slug(start);
    let same_nature =
        context.entries[end.id as usize].nature == context.entries[start.id as usize].nature;
    let same_amount = ratio <= 0.005;
    if (shares_name && ratio <= 0.5)
        || (same_service && ratio <= 0.3 && delta <= 6)
        || (same_amount && same_nature && delta <= 3 && a.points.len() >= 3)
    {
        Some(2.0 + if same_amount { 0.8 } else { 0.0 })
    } else {
        None
    }
}

/// Raccorde les séries qui se suivent.
fn join_tracks(
    context: &Context,
    names: &[String],
    currencies: &[u32],
    mut tracks: Vec<Track>,
) -> Vec<Track> {
    tracks.sort_by_key(|t| (t.first().date, t.first().id));
    let starts: Vec<i32> = tracks.iter().map(|t| t.first().date).collect();
    let mut slots: Vec<Option<Track>> = tracks.into_iter().map(Some).collect();
    // Du plus récent au plus ancien : ce qui suit est déjà raccordé.
    for i in (0..slots.len()).rev() {
        let Some(a) = slots[i].take() else {
            continue;
        };
        let end = a.last().date;
        let from = starts.partition_point(|&d| d <= end);
        let mut best: Option<(f64, i32, usize)> = None;
        for (j, slot) in slots.iter().enumerate().skip(from) {
            let gap = starts[j] - end;
            if gap > 3 * 366 {
                break;
            }
            let Some(b) = slot else {
                continue;
            };
            if currencies[a.family as usize] != currencies[b.family as usize] {
                continue;
            }
            // Deux morceaux sans preuve ne se confirment pas l'un l'autre
            // s'ils viennent de marchands différents.
            if let Some(proof) = continuation(context, names, &a, b)
                && best.is_none_or(|(p, g, _)| (proof, -gap) > (p, -g))
            {
                best = Some((proof, gap, j));
            }
        }
        slots[i] = Some(
            match best.and_then(|(p, _, j)| Some((p, slots[j].take()?))) {
                Some((proof, b)) => {
                    let mut a = a;
                    a.score += b.score + proof;
                    a.family = b.family;
                    a.points.extend(b.points);
                    a
                }
                None => a,
            },
        );
    }
    slots.into_iter().flatten().collect()
}

// ---------------------------------------------------------------------------
// Tarifs

/// Tarifs successifs : (rang de la première échéance, montant). Un écart d'une
/// seule échéance entre deux montants égaux n'est pas un changement.
fn levels(points: &[Point]) -> Vec<(usize, i64)> {
    let same = |a: i64, b: i64| (a - b).abs() as f64 <= 0.01 * a.max(b) as f64;
    let mut out: Vec<(usize, i64, usize)> = Vec::new();
    for (i, p) in points.iter().enumerate() {
        match out.last_mut() {
            Some((_, amount, n)) if same(*amount, p.amount) => *n += 1,
            _ => {
                if out.len() >= 2 {
                    let (_, back, m) = out[out.len() - 2];
                    let (_, _, n) = out[out.len() - 1];
                    if n == 1 && same(back, p.amount) {
                        out.pop();
                        let k = out.len() - 1;
                        out[k].2 = m + 2;
                        continue;
                    }
                }
                out.push((i, p.amount, 1));
            }
        }
    }
    out.into_iter().map(|(i, a, _)| (i, a)).collect()
}

fn mean(points: &[Point]) -> i64 {
    points.iter().map(|p| p.amount).sum::<i64>() / points.len().max(1) as i64
}

fn variance(points: &[Point]) -> f64 {
    let center = mean(points) as f64;
    let sum: f64 = points
        .iter()
        .map(|p| (p.amount as f64 - center).powi(2))
        .sum();
    sum / points.len().saturating_sub(1).max(1) as f64
}

/// Montant habituel, caractère variable et changements de tarif.
fn pricing(points: &[Point]) -> (i64, bool, Vec<PriceChange>) {
    let levels = levels(points);
    let changes = levels.len() - 1;
    // Des hausses qui s'enchaînent sans jamais redescendre sont des tarifs.
    let falls = levels.windows(2).filter(|w| w[1].1 < w[0].1).count();
    let variable = changes >= 2 && changes * 3 > points.len() - 1 && falls > 0 && falls < changes;
    let last = points[points.len() - 1];
    if !variable {
        let list = levels
            .windows(2)
            .map(|w| PriceChange {
                date: Date(points[w[1].0].date),
                from: Amount(w[0].1),
                to: Amount(w[1].1),
            })
            .collect();
        return (last.amount, false, list);
    }
    // Moyenne d'une année complète, pour gommer les saisons.
    let year = points.partition_point(|p| p.date <= last.date - 360);
    let usual = mean(&points[year..]);
    let before = points[..year].partition_point(|p| p.date <= last.date - 725);
    let list = if points[..year].len() - before >= 4 && points.len() - year >= 4 {
        let (older, recent) = (&points[before..year], &points[year..]);
        let previous = mean(older);
        let change = PriceChange {
            date: Date(points[year].date),
            from: Amount(previous),
            to: Amount(usual),
        };
        // L'écart doit dépasser nettement celui du hasard.
        let noise =
            (variance(older) / older.len() as f64 + variance(recent) / recent.len() as f64).sqrt();
        let real = (usual - previous).abs() as f64 > 2.5 * noise;
        if real && change.percent().abs() >= 5.0 {
            vec![change]
        } else {
            Vec::new()
        }
    } else {
        Vec::new()
    };
    (usual, true, list)
}

/// Arrondi au centime.
fn to_cents(value: f64) -> Amount {
    Amount((value / 100.0).round() as i64 * 100)
}

// ---------------------------------------------------------------------------
// Recherche

/// Cherche les dépenses récurrentes d'un compte, ou de tout le fichier.
/// `today` : les opérations datées d'après (échéances saisies d'avance) sont
/// laissées de côté.
pub fn detect(document: &Document, account: Option<usize>, today: Date) -> Report {
    let lang = crate::i18n::lang();
    let cores = std::thread::available_parallelism().map_or(1, |n| n.get());
    let scope: Vec<usize> = match account {
        Some(a) => vec![a],
        None => (0..document.accounts.len()).collect(),
    };
    // 1. Libellés.
    let mut jobs: Vec<(usize, std::ops::Range<usize>)> = Vec::new();
    for &a in &scope {
        let Some(account) = document.accounts.get(a) else {
            continue;
        };
        let n = account.operations.len();
        jobs.extend((0..n).step_by(CHUNK).map(|s| (a, s..(s + CHUNK).min(n))));
    }
    let examined: usize = jobs.iter().map(|(_, r)| r.len()).sum();
    let threads = if examined > 2 * CHUNK {
        cores.min(8)
    } else {
        1
    };
    let batches = parallel(jobs.len(), threads, |i| {
        let (a, lines) = &jobs[i];
        read_batch(document, *a, lines.clone(), today.0, lang)
    });
    let mut names: Vec<String> = Vec::new();
    let mut ids: HashMap<String, u32> = HashMap::new();
    let mut entries: Vec<Entry> = Vec::with_capacity(examined);
    let mut parts: HashMap<u32, Vec<u32>> = HashMap::new();
    let mut open_splits: HashMap<(u32, i32, String), u32> = HashMap::new();
    for batch in batches {
        let map: Vec<u32> = batch
            .signatures
            .into_iter()
            .map(|text| {
                *ids.entry(text).or_insert_with_key(|text| {
                    names.push(text.clone());
                    names.len() as u32 - 1
                })
            })
            .collect();
        entries.extend(batch.entries.into_iter().map(|e| Entry {
            signature: map[e.signature as usize],
            ..e
        }));
        // Les parts d'une même ventilation redeviennent une seule dépense.
        for e in batch.parts {
            let op = &document.accounts[e.account as usize].operations[e.line as usize];
            let key = split_key(op);
            match open_splits.get(&(e.account, e.date, key.clone())) {
                Some(&at) => {
                    entries[at as usize].amount += e.amount;
                    parts.entry(at).or_default().push(e.line);
                }
                None => {
                    open_splits.insert((e.account, e.date, key), entries.len() as u32);
                    entries.push(Entry {
                        signature: map[e.signature as usize],
                        ..e
                    });
                }
            }
        }
    }
    let Some(file_until) = document
        .accounts
        .iter()
        .flat_map(|a| a.operations.iter().map(|o| o.date))
        .filter(|&d| d <= today)
        .max()
    else {
        return Report::default();
    };

    // 2. Marchands.
    let mut samples: Vec<Option<u32>> = vec![None; names.len()];
    for (i, e) in entries.iter().enumerate() {
        if e.amount < 0 || samples[e.signature as usize].is_none() {
            samples[e.signature as usize] = Some(i as u32);
        }
    }
    let threads = if names.len() > 1_000 { cores.min(8) } else { 1 };
    let steps = names.len().div_ceil(256);
    let read: Vec<Vec<(String, Option<Merchant>)>> = parallel(steps, threads, |step| {
        (step * 256..((step + 1) * 256).min(names.len()))
            .map(|s| {
                let Some(i) = samples[s] else {
                    return (names[s].clone(), None);
                };
                let e = &entries[i as usize];
                let op = &document.accounts[e.account as usize].operations[e.line as usize];
                label::family(
                    &names[s],
                    bare_payee(&op.payee),
                    &op.details,
                    Amount(e.amount),
                    e.nature,
                    lang,
                )
            })
            .collect()
    });
    let (mut keys, merchants): (Vec<String>, Vec<Option<Merchant>>) =
        read.into_iter().flatten().unzip();
    unify_short_names(&mut keys, &merchants);
    unify_same_prices(&mut keys, &merchants, &entries);
    let categories = generics_by_category(document);
    let context = Context {
        document,
        entries: &entries,
        merchants: &merchants,
        categories: &categories,
    };

    // 3. Séries de chaque marchand, devise par devise.
    let account_currency: Vec<String> = document
        .accounts
        .iter()
        .map(|a| iso_currency(&a.currency))
        .collect();
    let mut currency_ids: HashMap<&str, u32> = HashMap::new();
    let mut families: HashMap<(&str, u32), u32> = HashMap::new();
    let mut family_names: Vec<&str> = Vec::new();
    let mut currencies: Vec<u32> = Vec::new();
    let mut debits: Vec<Vec<Point>> = Vec::new();
    let mut credits: Vec<Vec<Point>> = Vec::new();
    let account_currency_ids: Vec<u32> = account_currency
        .iter()
        .map(|c| {
            let next = currency_ids.len() as u32;
            *currency_ids.entry(c.as_str()).or_insert(next)
        })
        .collect();
    // Raccourci par signature et compte : la plupart se répètent.
    let mut cache: HashMap<(u32, u32), u32> = HashMap::new();
    for (i, e) in entries.iter().enumerate() {
        let currency = account_currency_ids[e.account as usize];
        let family = *cache.entry((e.signature, currency)).or_insert_with(|| {
            let key = keys[e.signature as usize].as_str();
            *families.entry((key, currency)).or_insert_with(|| {
                family_names.push(key);
                currencies.push(currency);
                debits.push(Vec::new());
                credits.push(Vec::new());
                debits.len() as u32 - 1
            })
        });
        let point = Point::new(e.date, e.amount.abs(), e.signature, e.account, i as u32);
        if e.amount < 0 {
            debits[family as usize].push(point);
        } else {
            credits[family as usize].push(point);
        }
    }
    // Les familles d'une seule dépense n'ont pas de rythme.
    let mut wanted: Vec<u32> = (0..debits.len() as u32)
        .filter(|&f| debits[f as usize].len() >= 2)
        .collect();
    wanted.sort_unstable_by_key(|&f| (std::cmp::Reverse(debits[f as usize].len()), f));
    let threads = if examined > 4_000 { cores.min(8) } else { 1 };
    // Les grosses familles une par une, les petites par paquets.
    let mut packs: Vec<Vec<u32>> = Vec::new();
    let mut weight = usize::MAX;
    for f in wanted {
        if weight >= 400 {
            packs.push(Vec::new());
            weight = 0;
        }
        weight += debits[f as usize].len();
        packs.last_mut().expect("paquet").push(f);
    }
    let tracks: Vec<Track> = parallel(packs.len(), threads, |i| {
        packs[i]
            .iter()
            .flat_map(|&f| tracks_of(&context, f, debits[f as usize].clone()))
            .collect::<Vec<_>>()
    })
    .into_iter()
    .flatten()
    .collect();

    // 4. Raccords, puis description.
    let mut tracks = join_tracks(&context, &names, &currencies, tracks);
    let account_until: Vec<i32> = document
        .accounts
        .iter()
        .map(|a| {
            let last = a
                .operations
                .iter()
                .map(|o| o.date.0)
                .filter(|&d| d <= today.0)
                .max();
            // Un compte laissé de côté n'a plus d'opérations : au-delà d'un
            // mois et demi, ce sont celles du fichier qui comptent.
            last.unwrap_or(0).max(file_until.0 - 45)
        })
        .collect();
    tracks.retain(|t| {
        let last = t.last();
        // Deux ou trois achats d'un inconnu, puis plus rien : une dépense
        // étalée plutôt qu'un abonnement.
        let gone = account_until[last.account as usize] - last.date > 3 * t.cadence.days();
        let doubtful = gone && t.points.len() <= 4 && context.profile(last.id).unknown;
        t.total(&context) >= THRESHOLD + if doubtful { 2.0 } else { 0.0 }
    });
    drop_internal_transfers(&context, &mut tracks);
    let mut used: HashSet<u32> = tracks
        .iter()
        .flat_map(|t| t.points.iter().map(|p| p.id))
        .collect();
    let mut items: Vec<Subscription> = tracks
        .iter()
        .filter_map(|track| {
            describe(
                &Description {
                    context: &context,
                    track,
                    family: family_names[track.family as usize],
                    debits: &debits[track.family as usize],
                    credits: &credits[track.family as usize],
                    parts: &parts,
                    known_until: account_until[track.last().account as usize],
                    today: today.0,
                },
                &mut used,
            )
        })
        .collect();
    mark_scheduled(document, &mut items, lang);
    Marks::load(document).apply(&mut items);
    items.sort_by(|a, b| {
        (
            a.is_ended(),
            std::cmp::Reverse(a.monthly),
            &a.label,
            a.first,
        )
            .cmp(&(
                b.is_ended(),
                std::cmp::Reverse(b.monthly),
                &b.label,
                b.first,
            ))
    });
    Report {
        items,
        known_until: Some(file_until),
        examined,
    }
}

/// Ce qui réunit les parts d'une ventilation : tiers, nombre de parts et
/// montant d'origine.
fn split_key(op: &Operation) -> String {
    let count = op
        .payee
        .split_once(']')
        .and_then(|(p, _)| p.split_once('/'))
        .map_or("", |(_, n)| n);
    let total = op
        .details
        .rfind("(Total")
        .map_or("", |at| &op.details[at..]);
    format!("{count}|{total}|{}", bare_payee(&op.payee))
}

/// « serenity » et « serenity fitness » : le nom court rejoint le nom long
/// s'il n'y en a qu'un. Une enseigne reconnue garde son nom : « amazon »
/// (Prime) n'est pas « amazon eu » (les achats).
fn unify_short_names(keys: &mut [String], merchants: &[Option<Merchant>]) {
    let mut longer: HashMap<&str, Option<&str>> = HashMap::new();
    for key in keys.iter() {
        if let Some((first, _)) = key.split_once(' ') {
            longer
                .entry(first)
                .and_modify(|found| {
                    if *found != Some(key.as_str()) {
                        *found = None;
                    }
                })
                .or_insert(Some(key.as_str()));
        }
    }
    let renamed: Vec<(usize, String)> = keys
        .iter()
        .enumerate()
        .filter(|(i, k)| {
            k.len() >= 4
                && !k.contains(' ')
                && !label::is_generic(k)
                && !merchants[*i].is_some_and(|m| m.strong)
        })
        .filter_map(|(i, k)| Some((i, (*longer.get(k.as_str())?)?.to_string())))
        .collect();
    for (i, name) in renamed {
        keys[i] = name;
    }
}

/// « zyloflix dublin » et « zyloflix amsterdam » : même premier mot et même
/// montant habituel, donc même marchand ; le second mot est une ville ou un
/// complément qui change.
fn unify_same_prices(keys: &mut [String], merchants: &[Option<Merchant>], entries: &[Entry]) {
    let mut by_first: HashMap<&str, Vec<usize>> = HashMap::new();
    for (i, key) in keys.iter().enumerate() {
        if let Some((first, _)) = key.split_once(' ')
            && first.len() >= 4
            && !label::is_generic(first)
            && !merchants[i].is_some_and(|m| m.strong)
        {
            by_first.entry(first).or_default().push(i);
        }
    }
    by_first.retain(|_, list| list.iter().any(|&i| keys[i] != keys[list[0]]));
    if by_first.is_empty() {
        return;
    }
    let mut wanted = vec![false; keys.len()];
    for &i in by_first.values().flatten() {
        wanted[i] = true;
    }
    // Montant le plus fréquent de chaque nom.
    let mut counts: HashMap<(&str, i64), usize> = HashMap::new();
    for e in entries {
        if wanted[e.signature as usize] && e.amount < 0 {
            *counts
                .entry((keys[e.signature as usize].as_str(), e.amount))
                .or_default() += 1;
        }
    }
    let mut usual: HashMap<&str, (usize, i64, usize)> = HashMap::new();
    for (&(key, amount), &n) in &counts {
        let best = usual.entry(key).or_insert((n, amount, 0));
        best.2 += n;
        if (n, amount) > (best.0, best.1) {
            (best.0, best.1) = (n, amount);
        }
    }
    // Le nom le plus courant l'emporte.
    let mut leaders: HashMap<(&str, i64), (usize, &str)> = HashMap::new();
    for (&key, &(n, amount, total)) in &usual {
        if n * 2 < total {
            continue;
        }
        let first = key.split(' ').next().unwrap_or(key);
        let leader = leaders.entry((first, amount)).or_insert((n, key));
        if (n, key) > *leader {
            *leader = (n, key);
        }
    }
    let renamed: Vec<(usize, String)> = by_first
        .iter()
        .flat_map(|(first, list)| list.iter().map(move |&i| (*first, i)))
        .filter_map(|(first, i)| {
            let &(n, amount, total) = usual.get(keys[i].as_str())?;
            let (_, leader) = leaders.get(&(first, amount))?;
            (n * 2 >= total && *leader != keys[i]).then(|| (i, leader.to_string()))
        })
        .collect();
    for (i, name) in renamed {
        keys[i] = name;
    }
}

/// Écarte les virements reçus sur un autre compte du fichier, même sans lien
/// entre les deux lignes (relevés importés séparément).
fn drop_internal_transfers(context: &Context, tracks: &mut Vec<Track>) {
    let is_transfer = |p: &Point| {
        matches!(
            context.entries[p.id as usize].nature,
            Some(Nature::Transfer) | None
        )
    };
    let wanted: HashSet<i64> = tracks
        .iter()
        .flat_map(|t| t.points.iter())
        .filter(|p| is_transfer(p))
        .map(|p| p.amount)
        .collect();
    if wanted.is_empty() || context.document.accounts.len() < 2 {
        return;
    }
    let mut received: HashMap<i64, Vec<(i32, u32)>> = HashMap::new();
    for (a, account) in context.document.accounts.iter().enumerate() {
        for op in &account.operations {
            if op.amount.0 > 0 && wanted.contains(&op.amount.0) {
                received
                    .entry(op.amount.0)
                    .or_default()
                    .push((op.date.0, a as u32));
            }
        }
    }
    tracks.retain(|t| {
        let internal = t
            .points
            .iter()
            .filter(|p| {
                is_transfer(p)
                    && received.get(&p.amount).is_some_and(|list| {
                        list.iter()
                            .any(|&(d, a)| a != p.account && (-2..=4).contains(&(d - p.date)))
                    })
            })
            .count();
        internal * 2 < t.points.len()
    });
}

/// Tout ce qu'il faut pour décrire une série.
struct Description<'a> {
    context: &'a Context<'a>,
    track: &'a Track,
    family: &'a str,
    debits: &'a [Point],
    credits: &'a [Point],
    parts: &'a HashMap<u32, Vec<u32>>,
    known_until: i32,
    today: i32,
}

fn describe(d: &Description, used: &mut HashSet<u32>) -> Option<Subscription> {
    let Description {
        context,
        track,
        parts,
        ..
    } = d;
    let points = &track.points;
    let last = *track.last();
    let cadence = track.cadence;
    let profile = context.profile(last.id);
    let kind = profile.kind?;
    let op = context.operation(last.id);
    let close = |a: i64, b: i64| (a - b).abs() * 200 <= a.max(b);

    // Prélèvements en double et remboursements.
    let mut doubles: Vec<Point> = Vec::new();
    for p in d.debits {
        if !used.contains(&p.id)
            && points
                .iter()
                .any(|q| (q.date - p.date).abs() <= 12 && close(q.amount, p.amount))
        {
            used.insert(p.id);
            doubles.push(*p);
        }
    }
    let mut refunds: Vec<Point> = Vec::new();
    for p in d.credits {
        if !used.contains(&p.id)
            && points
                .iter()
                .chain(&doubles)
                .any(|q| (0..=60).contains(&(p.date - q.date)) && close(q.amount, p.amount))
        {
            used.insert(p.id);
            refunds.push(*p);
        }
    }

    // Interruptions : plus d'échéances manquées qu'une série n'en saute.
    let pauses: Vec<(Date, Date)> = points
        .windows(2)
        .filter(|w| series::periods_between(&w[0], &w[1], cadence) > 3)
        .map(|w| (Date(w[0].date), Date(w[1].date)))
        .collect();
    let (on_time, missed) = series::punctuality(points, cadence);
    let skipped_in_pauses: usize = points
        .windows(2)
        .map(|w| series::periods_between(&w[0], &w[1], cadence))
        .filter(|&k| k > 3)
        .map(|k| k as usize - 1)
        .sum();

    let (usual, variable, changes) = pricing(points);
    let (skipped, before_break) = series::yearly_break(points, cadence);
    let per_year = cadence.per_year() - f64::from(skipped);
    let annual = to_cents(usual as f64 * per_year);
    let monthly = to_cents(usual as f64 * per_year / 12.0);
    let day = cadence.months().map(|_| series::anchor_day(points.iter()));
    let next = series::next_date(
        &last,
        day.unwrap_or(1),
        cadence,
        if before_break { skipped } else { 0 },
    );
    let late_by = d.known_until - next;
    let status = if late_by <= cadence.grace() {
        Status::Active
    } else if late_by <= cadence.grace() + cadence.days().min(45) {
        Status::Late
    } else {
        Status::Ended
    };

    let mut lines: Vec<Point> = points
        .iter()
        .chain(&doubles)
        .chain(&refunds)
        .copied()
        .collect();
    lines.sort_unstable_by_key(|p| (p.date, p.id));
    let operations = lines
        .iter()
        .flat_map(|p| {
            let account = &context.document.accounts[p.account as usize].operations;
            let rest = parts.get(&p.id).into_iter().flatten();
            std::iter::once(context.operation(p.id).uid)
                .chain(rest.map(|&line| account[line as usize].uid))
        })
        .collect();
    let paid = points.iter().chain(&doubles).map(|p| p.amount).sum::<i64>()
        - refunds.iter().map(|p| p.amount).sum::<i64>();
    let payee = bare_payee(&op.payee);
    let readable = match label::payee_text(payee, crate::i18n::lang()) {
        PayeeText::Useful(_) => label::display(payee, crate::i18n::lang()),
        // « VIR » : c'est le détail qui dit de quoi il s'agit.
        _ if !op.details.trim().is_empty() => label::display(&op.details, crate::i18n::lang()),
        _ => payee.to_string(),
    };
    let account = last.account as usize;
    Some(Subscription {
        family: d.family.to_string(),
        label: readable,
        payee: payee.to_string(),
        details: op.details.clone(),
        // Un prix fixe, prélevé ou débité de la carte par un inconnu : c'est le
        // plus souvent un service.
        kind: if profile.unknown
            && !variable
            && matches!(
                context.entries[last.id as usize].nature,
                Some(Nature::DirectDebit | Nature::Card)
            ) {
            Kind::Subscription
        } else {
            kind
        },
        kind_chosen: false,
        cadence,
        status,
        account,
        currency: context.document.accounts[account].currency.clone(),
        mode: op.mode.clone(),
        category: op.category,
        operations,
        count: points.len(),
        first: Date(points[0].date),
        last: Date(last.date),
        next: (status != Status::Ended).then_some(Date(next)),
        day,
        amount: Amount(last.amount),
        variable,
        usual: Amount(usual),
        monthly,
        annual,
        paid: Amount(paid),
        changes,
        duplicates: doubles.len(),
        refunds: refunds.len(),
        pauses,
        confidence: (1.0 / (1.0 + (-(track.total(context) - THRESHOLD) / 2.0).exp())).min(0.99)
            as f32,
        evidence: Evidence {
            on_time,
            missed: missed.saturating_sub(skipped_in_pauses),
            ..profile.evidence
        },
        scheduled: false,
        ignored: false,
        known_until: Date(d.known_until.min(d.today)),
    })
}

// ---------------------------------------------------------------------------
// Échéancier

/// Marchand d'un libellé isolé (échéance), comme pour les opérations.
fn family_of(
    payee: &str,
    details: &str,
    amount: Amount,
    mode: &Mode,
    lang: Lang,
) -> Option<String> {
    let payee = bare_payee(payee);
    let text = match label::payee_text(payee, lang) {
        PayeeText::Useful(text) => Some(text),
        PayeeText::Useless(fallback) => label::details_text(details, lang).or(fallback),
        PayeeText::CardStatement => None,
    }?;
    let nature = nature_of(Nature::from_label(payee, None), mode);
    let amount = Amount(-amount.0.abs());
    Some(label::family(&text, payee, details, amount, nature, lang).0)
}

/// Reconnaît les dépenses déjà dans l'échéancier. Une échéance ne vaut que
/// pour une dépense : celle dont le montant est le plus proche.
fn mark_scheduled(document: &Document, items: &mut [Subscription], lang: Lang) {
    let Ok(loaded) = scheduler::load(document) else {
        return;
    };
    for schedule in loaded.schedules.iter().filter(|s| !s.is_finished()) {
        if let Some(i) = matching(document, schedule, items, lang) {
            items[i].scheduled = true;
        }
    }
}

fn matching(
    document: &Document,
    schedule: &Schedule,
    items: &[Subscription],
    lang: Lang,
) -> Option<usize> {
    let account = document
        .accounts
        .iter()
        .position(|a| a.uid == schedule.account)?;
    let family = family_of(
        &schedule.payee,
        &schedule.details,
        schedule.amount,
        &schedule.mode,
        lang,
    );
    items
        .iter()
        .enumerate()
        .filter(|(_, s)| !s.scheduled)
        .filter_map(|(i, s)| {
            let wanted = schedule.amount.0.abs().max(1) as f64;
            let gap = (s.usual.0.max(1) as f64 / wanted)
                .ln()
                .abs()
                .min((s.amount.0.max(1) as f64 / wanted).ln().abs());
            let same_period = s.cadence.period() == schedule.period;
            // Le nom court et le nom long du même marchand se valent.
            let same_name = family.as_ref().is_some_and(|f| {
                *f == s.family
                    || s.family.starts_with(&format!("{f} "))
                    || f.starts_with(&format!("{} ", s.family))
            });
            let same_day = s.day.is_none_or(|day| {
                use chrono::Datelike;
                let wanted = schedule
                    .anchor_day
                    .unwrap_or(schedule.next_date.to_naive().day() as u8);
                (i32::from(day) - i32::from(wanted)).abs() <= 3
            });
            let fits = (same_name && gap <= 0.4)
                || (s.account == account && same_period && same_day && gap <= 0.005);
            fits.then_some((i, gap + if same_name { 0.0 } else { 1.0 }))
        })
        .min_by(|a, b| a.1.total_cmp(&b.1))
        .map(|(i, _)| i)
}

/// Échéance qui reprend une dépense : même compte, mode, catégorie et montant,
/// à partir de la prochaine date attendue après `today`.
pub fn to_schedule(document: &Document, item: &Subscription, today: Date) -> Option<Schedule> {
    let account = document.accounts.get(item.account)?;
    let mut schedule = Schedule {
        account: account.uid.clone(),
        transfer: None,
        payee: item.label.clone(),
        details: String::new(),
        mode: item.mode.clone(),
        category: item.category,
        amount: Amount(-item.usual.0),
        next_date: item.next?,
        end_date: None,
        anchor_day: item.day,
        period: item.cadence.period(),
        auto_insert: true,
        postpone: Postpone::default(),
        exceptions: Vec::new(),
    };
    while schedule.next_date <= today {
        if !schedule.advance() {
            return None;
        }
    }
    Some(schedule)
}

/// Ajoute la dépense `items[index]` à l'échéancier, sauf si elle y est déjà ;
/// renvoie vrai si elle a été ajoutée. `items` : toute la liste trouvée, pour
/// ne pas confondre deux dépenses du même marchand.
pub fn add_to_scheduler(
    document: &mut Document,
    items: &[Subscription],
    index: usize,
    today: Date,
) -> crate::Result<bool> {
    let mut schedules = scheduler::load(document)?.schedules;
    let mut fresh = items.to_vec();
    fresh.iter_mut().for_each(|s| s.scheduled = false);
    mark_scheduled(document, &mut fresh, crate::i18n::lang());
    let Some(item) = fresh.get(index).filter(|s| !s.scheduled) else {
        return Ok(false);
    };
    let Some(schedule) = to_schedule(document, item, today) else {
        return Ok(false);
    };
    schedules.push(schedule);
    scheduler::save(document, &schedules)?;
    Ok(true)
}

// ---------------------------------------------------------------------------
// Export

/// État affiché, le plus utile d'abord.
pub fn status_label(item: &Subscription) -> String {
    if item.ignored {
        return tr!("Ignoré").into();
    }
    match item.status {
        Status::Ended => return tr!("Arrêté").into(),
        Status::Late => return tr!("En retard").into(),
        Status::Active => {}
    }
    match item.recent_change() {
        Some(c) if c.percent().abs() >= 0.5 => {
            let percent = c.percent().abs().round().max(1.0);
            if c.is_increase() {
                tr!("Hausse de {} %", percent)
            } else {
                tr!("Baisse de {} %", percent)
            }
        }
        _ => tr!("Actif").into(),
    }
}

/// Liste au format CSV, lisible directement par Excel (UTF-8 avec marque
/// d'ordre, séparateur et décimales de la langue, dates ISO).
pub fn csv<'a>(document: &Document, items: impl Iterator<Item = &'a Subscription>) -> String {
    // Un texte qui commence par « = » ou « + » serait lu comme une formule.
    let text = |t: &str| {
        let formula = t.starts_with(['=', '+', '@', '-']);
        ExportValue::Text(if formula {
            format!("'{t}")
        } else {
            t.to_string()
        })
    };
    let date = |d: Date| ExportValue::Text(d.to_naive().to_string());
    let header = [
        tr!("Dépense"),
        tr!("Nature"),
        tr!("Compte"),
        tr!("Catégorie"),
        tr!("Rythme"),
        tr!("Montant"),
        tr!("Coût mensuel"),
        tr!("Coût annuel"),
        tr!("Devise"),
        tr!("Première"),
        tr!("Dernière"),
        tr!("Prochaine"),
        tr!("Nombre"),
        tr!("État"),
        tr!("Échéancier"),
        tr!("Confiance"),
    ];
    let mut rows = vec![
        header
            .iter()
            .map(|h| ExportValue::Text(h.to_string()))
            .collect::<Vec<_>>(),
    ];
    for s in items {
        rows.push(vec![
            text(&s.label),
            text(s.kind.label()),
            text(&document.accounts[s.account].name),
            text(
                &s.category
                    .and_then(|c| document.category_label(c))
                    .unwrap_or_default(),
            ),
            text(s.cadence.label()),
            ExportValue::Amount(s.usual),
            ExportValue::Amount(s.monthly),
            ExportValue::Amount(s.annual),
            text(&iso_currency(&s.currency)),
            date(s.first),
            date(s.last),
            s.next.map_or(ExportValue::Text(String::new()), date),
            ExportValue::Text(s.count.to_string()),
            text(&status_label(s)),
            text(if s.scheduled { tr!("oui") } else { tr!("non") }),
            ExportValue::Text(tr!("{} %", (s.confidence * 100.0).round())),
        ]);
    }
    let separator = match crate::i18n::lang() {
        Lang::Fr => ';',
        Lang::En => ',',
    };
    let options = ExportOptions {
        separator,
        ..ExportOptions::default()
    };
    format!("\u{FEFF}{}", csv_text(&rows, &options))
}
