//! Ce que l'utilisateur a dit des dépenses trouvées : faux positifs masqués
//! et nature corrigée. C'est rangé dans le fichier de comptes, sous [`KEY`].

use serde::{Deserialize, Serialize};

use super::{Cadence, Kind, Subscription};
use crate::feature_store::{self, FeatureError};
use crate::model::{Amount, Document, FeatureData};

/// Clé de [`Document::feature_data`].
pub const KEY: &str = "subscriptions.v6";

/// Opérations retenues pour reconnaître une dépense.
const REMEMBERED: usize = 6;

/// Avis de l'utilisateur sur une dépense. La recherche étant refaite à chaque
/// ouverture, la dépense est retrouvée par ses opérations, ou à défaut par son
/// marchand, son rythme et un montant proche.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Mark {
    pub family: String,
    pub cadence: Cadence,
    pub amount: Amount,
    /// Identifiants de quelques opérations.
    pub operations: Vec<u64>,
    #[serde(default)]
    pub ignored: bool,
    #[serde(default)]
    pub kind: Option<Kind>,
}

impl Mark {
    fn new(item: &Subscription) -> Self {
        let ops = &item.operations;
        let half = REMEMBERED / 2;
        let mut operations: Vec<u64> = ops.iter().take(half).copied().collect();
        operations.extend(ops.iter().skip(half.max(ops.len().saturating_sub(half))));
        Self {
            family: item.family.clone(),
            cadence: item.cadence,
            amount: item.usual,
            operations,
            ignored: false,
            kind: None,
        }
    }

    fn matches(&self, item: &Subscription) -> bool {
        if item.operations.iter().any(|o| self.operations.contains(o)) {
            return true;
        }
        let ratio = item.usual.0.max(1) as f64 / self.amount.0.max(1) as f64;
        self.family == item.family && self.cadence == item.cadence && (0.8..=1.25).contains(&ratio)
    }

    fn is_empty(&self) -> bool {
        !self.ignored && self.kind.is_none()
    }
}

/// Tous les avis du fichier.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Marks {
    #[serde(default)]
    pub list: Vec<Mark>,
}

impl Marks {
    /// Avis du fichier (aucun si la donnée est absente ou illisible).
    pub fn load(document: &Document) -> Self {
        feature_store::get(document, KEY)
            .and_then(Result::ok)
            .unwrap_or_default()
    }

    pub fn save(&self, document: &mut Document) -> Result<(), FeatureError> {
        if self.list.is_empty() {
            feature_store::remove(document, KEY);
            return Ok(());
        }
        feature_store::set(document, KEY, self)
    }

    pub(super) fn apply(&self, items: &mut [Subscription]) {
        for item in items {
            if let Some(mark) = self.list.iter().find(|m| m.matches(item)) {
                item.ignored = mark.ignored;
                if let Some(kind) = mark.kind {
                    item.kind = kind;
                    item.kind_chosen = true;
                }
            }
        }
    }

    /// Modifie l'avis sur une dépense (créé au besoin, retiré s'il ne dit plus
    /// rien).
    fn update(&mut self, item: &Subscription, change: impl FnOnce(&mut Mark)) {
        let at = self
            .list
            .iter()
            .position(|m| m.matches(item))
            .unwrap_or_else(|| {
                self.list.push(Mark::new(item));
                self.list.len() - 1
            });
        change(&mut self.list[at]);
        if self.list[at].is_empty() {
            self.list.remove(at);
        }
    }

    /// Masque ou rétablit une dépense.
    pub fn set_ignored(&mut self, item: &Subscription, ignored: bool) {
        self.update(item, |m| m.ignored = ignored);
    }

    /// Corrige la nature d'une dépense (`None` : celle trouvée).
    pub fn set_kind(&mut self, item: &Subscription, kind: Option<Kind>) {
        self.update(item, |m| m.kind = kind);
    }
}

/// Fusionne les avis modifiés sur deux postes : chacun garde les siens, et
/// `ours` l'emporte sur une même dépense. `None` si une donnée est illisible.
pub(crate) fn merge_marks(
    base: Option<&FeatureData>,
    ours: &FeatureData,
    theirs: &FeatureData,
) -> Option<FeatureData> {
    let read = |f: &FeatureData| rmp_serde::from_slice::<Marks>(&f.value).ok();
    let base = match base {
        Some(f) => read(f)?,
        None => Marks::default(),
    };
    let (mut merged, theirs) = (read(ours)?, read(theirs)?);
    let same = |a: &Mark, b: &Mark| {
        a.operations.iter().any(|o| b.operations.contains(o))
            || (a.family == b.family && a.cadence == b.cadence && a.amount == b.amount)
    };
    // Retirés ailleurs et inchangés ici.
    merged
        .list
        .retain(|m| !base.list.contains(m) || theirs.list.iter().any(|t| same(m, t)));
    for t in &theirs.list {
        if base.list.contains(t) {
            // Inchangé là-bas : notre version, même retirée, l'emporte.
            continue;
        }
        match merged.list.iter_mut().find(|m| same(m, t)) {
            Some(m) if base.list.contains(m) => *m = t.clone(),
            Some(_) => {}
            None => merged.list.push(t.clone()),
        }
    }
    Some(FeatureData {
        key: ours.key.clone(),
        value: rmp_serde::to_vec_named(&merged).ok()?,
    })
}
