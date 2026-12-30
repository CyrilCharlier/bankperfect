//! Lecture des libellés : mots utiles, marchand, natures d'opération et mots
//! qui annoncent un abonnement.

use crate::categorize::dictionary::{Dictionary, STRONG};
use crate::categorize::taxonomy;
use crate::categorize::text::{Nature, is_noise, words};
use crate::i18n::Lang;
use crate::model::Amount;

/// Mots significatifs gardés d'un libellé.
const MAX_TOKENS: usize = 6;

/// Intermédiaires de paiement : le vrai marchand est le mot qui suit, ou le
/// détail.
const INTERMEDIARIES: &[&str] = &[
    "paypal",
    "pp",
    "klarna",
    "alma",
    "mollie",
    "adyen",
    "gocardless",
];

/// Mots qui annoncent une dépense récurrente, sans désigner le marchand.
const HINTS: &[&str] = &[
    "abonnement",
    "abonnements",
    "abo",
    "abt",
    "cotisation",
    "cotis",
    "mensualite",
    "mensualites",
    "forfait",
    "adhesion",
    "renouvellement",
    "subscription",
    "membership",
    "renewal",
    "premium",
];

/// Mots des dates écrites et des périodes de facturation.
const PERIODS: &[&str] = &[
    "janvier",
    "janv",
    "fevrier",
    "fevr",
    "fev",
    "mars",
    "avril",
    "avr",
    "mai",
    "juin",
    "juillet",
    "juil",
    "aout",
    "septembre",
    "sept",
    "octobre",
    "oct",
    "novembre",
    "nov",
    "decembre",
    "dec",
    "january",
    "february",
    "march",
    "april",
    "june",
    "july",
    "august",
    "september",
    "october",
    "november",
    "december",
    "mensuel",
    "mensuelle",
    "annuel",
    "annuelle",
    "trimestre",
    "trimestriel",
    "trimestrielle",
    "semestre",
    "echeance",
    "echeances",
    "periode",
    "monthly",
    "annual",
    "yearly",
];

/// Mots trop généraux pour désigner un marchand à eux seuls.
const GENERIC: &[&str] = &[
    "assurance",
    "assurances",
    "mutuelle",
    "credit",
    "pret",
    "loyer",
    "loyers",
    "eau",
    "gaz",
    "electricite",
    "internet",
    "mobile",
    "telephone",
    "sport",
    "sports",
    "fitness",
    "syndic",
    "impot",
    "impots",
    "taxe",
    "banque",
    "service",
    "services",
    "association",
    "asso",
    "club",
    "piscine",
    "ecole",
    "creche",
    "cantine",
    "restaurant",
    "boulangerie",
    "pharmacie",
    "garage",
    "docteur",
    "monsieur",
    "madame",
    "mr",
    "mme",
    "dr",
    "saint",
    "insurance",
    "rent",
    "gym",
    "water",
    "energy",
    "mortgage",
    "loan",
    "tax",
];

/// Mot de code : référence, numéro de mandat ou de carte, date. « 1password »
/// ou « canal4 » restent des noms.
fn is_code(word: &str) -> bool {
    let digits = word.bytes().filter(u8::is_ascii_digit).count();
    digits > 0 && !(digits <= 2 && word.len() - digits >= 4)
}

/// Relevé de carte à débit différé : c'est le total d'achats déjà connus.
fn is_card_statement(list: &[String]) -> bool {
    let has = |w: &str| list.iter().any(|x| x == w);
    (has("differe") || has("differes") || has("releve") || has("factures"))
        && (has("carte") || has("cartes") || has("cb") || has("debit"))
}

/// Ce que dit le libellé (tiers) d'une opération.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum PayeeText {
    /// Mots utiles, séparés par des espaces.
    Useful(String),
    /// Rien qui désigne un marchand : le détail le dira peut-être ; sinon, ce
    /// mot (« cotisation », « paypal »), s'il y en a un.
    Useless(Option<String>),
    /// Relevé de carte : ses achats sont déjà dans le fichier.
    CardStatement,
}

/// Rangs des mots qui ne viennent ni de la banque, ni d'une référence.
fn useful_words(list: &[String], lang: Lang) -> impl Iterator<Item = &str> {
    list.iter()
        .enumerate()
        .filter(move |(i, w)| {
            w.len() >= 2 && !is_noise(w, *i, lang) && !is_code(w) && !PERIODS.contains(&w.as_str())
        })
        .map(|(_, w)| w.as_str())
}

fn join(mut list: Vec<&str>) -> Option<String> {
    list.dedup();
    list.truncate(MAX_TOKENS);
    (!list.is_empty()).then(|| list.join(" "))
}

/// Mots utiles du tiers.
pub(super) fn payee_text(payee: &str, lang: Lang) -> PayeeText {
    let list = words(payee);
    if is_card_statement(&list) {
        return PayeeText::CardStatement;
    }
    let (vague, names): (Vec<&str>, Vec<&str>) =
        useful_words(&list, lang).partition(|w| HINTS.contains(w) || INTERMEDIARIES.contains(w));
    match join(names) {
        Some(text) => PayeeText::Useful(text),
        None => PayeeText::Useless(join(vague)),
    }
}

/// Mots utiles du détail, quand le tiers ne dit rien.
pub(super) fn details_text(details: &str, lang: Lang) -> Option<String> {
    let list = words(details);
    join(
        useful_words(&list, lang)
            .filter(|w| !HINTS.contains(w) && !INTERMEDIARIES.contains(w))
            .collect(),
    )
}

/// Le texte annonce-t-il un abonnement (« cotisation », « forfait »…) ?
pub(super) fn announces(text: &str) -> bool {
    words(text).iter().any(|w| HINTS.contains(&w.as_str()))
}

/// Achat payé en plusieurs fois (« 3X », « en 4 fois ») : une dépense étalée,
/// pas un abonnement.
pub(super) fn is_instalment(payee: &str) -> bool {
    let list = words(payee);
    let count = |w: &str| w.parse::<u32>().is_ok_and(|n| (2..=12).contains(&n));
    list.iter().any(|w| w.strip_suffix('x').is_some_and(count))
        || list.windows(2).any(|w| count(&w[0]) && w[1] == "fois")
}

/// Marchand reconnu par le dictionnaire.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct Merchant {
    pub slug: &'static str,
    pub strong: bool,
}

/// Famille d'un libellé : les opérations d'un même marchand, quelle que soit
/// la suite du texte. C'est l'enseigne reconnue par le dictionnaire, sinon
/// les deux premiers mots.
pub(super) fn family(
    signature: &str,
    payee: &str,
    details: &str,
    amount: Amount,
    nature: Option<Nature>,
    lang: Lang,
) -> (String, Option<Merchant>) {
    let found = Dictionary::builtin_for(lang).lookup(payee, details, amount, nature);
    let merchant = found.as_ref().map(|m| Merchant {
        slug: m.slug,
        strong: m.confidence >= STRONG,
    });
    if let Some(m) = &found
        && m.confidence >= STRONG
        && !kept_by_words(m.slug)
        && !m.pattern.split(' ').all(is_generic)
        && m.pattern
            .split(' ')
            .next()
            .is_some_and(|w| signature.split(' ').any(|s| s.starts_with(w)))
    {
        // « free telecom » et « free hautdebit » : même enseigne, le reste
        // du libellé change d'un relevé à l'autre.
        let first = m.pattern.split(' ').next().unwrap_or_default();
        let key = if m.slug.starts_with("abonnements.") && first.len() >= 3 {
            first.to_string()
        } else {
            m.pattern.clone()
        };
        return (key, merchant);
    }
    let mut it = signature.split(' ');
    let key = match (it.next(), it.next()) {
        (Some(a), Some(b)) => format!("{a} {b}"),
        (Some(a), None) => a.to_string(),
        _ => String::new(),
    };
    (key, merchant)
}

pub(super) fn is_generic(word: &str) -> bool {
    GENERIC.contains(&word) || HINTS.contains(&word)
}

/// Catégories où l'enseigne ne suffit pas (chaque magasin est un tiers).
fn kept_by_words(slug: &str) -> bool {
    matches!(
        taxonomy::parent_slug(slug),
        "alimentation" | "shopping" | "vacances" | "virements"
    ) || matches!(slug, "logement.loyer" | "impots")
}

/// Libellé lisible : le texte de la banque sans ses préfixes, dates,
/// références et numéros de carte.
pub(super) fn display(payee: &str, lang: Lang) -> String {
    let mut out: Vec<&str> = Vec::new();
    for raw in payee.split_whitespace() {
        let list = words(raw);
        if list.is_empty() {
            continue;
        }
        let digits = raw.bytes().filter(u8::is_ascii_digit).count();
        let letters = raw.chars().filter(|c| c.is_alphabetic()).count();
        let leading = out.is_empty();
        if list.iter().all(|w| is_code(w)) && (digits >= 2 || letters == 0)
            || (leading
                && list.iter().all(|w| is_noise(w, 0, lang))
                && !["le", "la", "les", "the"].contains(&list[0].as_str()))
        {
            continue;
        }
        out.push(raw);
    }
    // Mots de liaison laissés seuls en fin de texte (« NETFLIX du »).
    while out.len() > 1
        && out.last().is_some_and(|w| {
            words(w)
                .iter()
                .all(|w| is_noise(w, 1, lang) && w.len() <= 5)
        })
    {
        out.pop();
    }
    let text = out.join(" ");
    let text = text.trim_matches(|c: char| c == '*' || c == '-' || c == '/' || c.is_whitespace());
    if text.is_empty() {
        payee.trim().to_string()
    } else {
        text.to_string()
    }
}
