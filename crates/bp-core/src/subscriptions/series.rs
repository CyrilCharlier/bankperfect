//! Recherche des séries périodiques parmi les dépenses d'un même marchand.
//!
//! Une série est une chaîne d'opérations où chacune suit la précédente d'une
//! ou de quelques périodes. Chaque maillon reçoit un poids de preuve (un
//! logarithme de rapport de vraisemblance) : positif quand l'opération tombe
//! bien plus près de la date attendue que ne le ferait un achat au hasard
//! chez ce marchand, négatif quand le montant change, qu'une échéance manque
//! ou que d'autres achats semblables s'intercalent. La meilleure chaîne
//! s'obtient par programmation dynamique, en temps presque linéaire.

use super::Cadence;

/// Dépense prête pour la recherche.
#[derive(Debug, Clone, Copy)]
pub(super) struct Point {
    pub date: i32,
    /// Montant positif, en dix-millièmes.
    pub amount: i64,
    pub signature: u32,
    pub account: u32,
    /// Rang dans la liste générale.
    pub id: u32,
    /// Année × 12 + mois, jour du mois et jour de la semaine (lundi = 0).
    month: i32,
    day: u8,
    weekday: u8,
    month_end: bool,
}

impl Point {
    pub fn new(date: i32, amount: i64, signature: u32, account: u32, id: u32) -> Self {
        let (month, day) = civil(date);
        Self {
            date,
            amount,
            signature,
            account,
            id,
            month,
            day,
            weekday: weekday(date),
            month_end: day == days_in_month(month),
        }
    }
}

/// Réglages d'une périodicité.
struct Shape {
    cadence: Cadence,
    /// Écart maximal à la date attendue, en jours.
    tolerance: i32,
    /// Dispersion habituelle, en jours.
    spread: f64,
    /// Échéances consécutives qui peuvent manquer.
    skips: i32,
    /// Montant identique exigé : à la semaine, tout marchand habituel a l'air
    /// régulier.
    strict: bool,
    /// Preuve demandée en plus.
    handicap: f64,
}

const fn shape(
    cadence: Cadence,
    tolerance: i32,
    spread: f64,
    skips: i32,
    strict: bool,
    handicap: f64,
) -> Shape {
    Shape {
        cadence,
        tolerance,
        spread,
        skips,
        strict,
        handicap,
    }
}

const SHAPES: [Shape; 8] = [
    shape(Cadence::Weekly, 2, 0.5, 1, true, 4.0),
    shape(Cadence::Biweekly, 2, 0.7, 1, true, 3.0),
    shape(Cadence::FourWeekly, 2, 0.6, 1, true, 1.0),
    shape(Cadence::Monthly, 7, 1.5, 2, false, 0.0),
    shape(Cadence::Bimonthly, 9, 2.0, 1, false, 0.5),
    shape(Cadence::Quarterly, 12, 2.5, 1, false, 0.0),
    shape(Cadence::Semiannual, 16, 3.5, 1, false, 0.5),
    shape(Cadence::Annual, 25, 4.5, 1, false, 0.0),
];

/// Montants considérés comme identiques (rapport).
const SAME_AMOUNT: f64 = 1.005;
/// Poids d'un montant identique au précédent.
const SAME_AMOUNT_BONUS: f64 = 0.8;
/// Une échéance manquée.
const SKIP_COST: f64 = 2.0;
/// Un achat semblable, non expliqué, entre deux échéances.
const INTRUDER_COST: f64 = 1.0;
/// Changement de montant alors que l'ancien continue d'être prélevé, ou que
/// le nouveau l'était déjà : ce sont deux dépenses menées de front.
const PARALLEL_COST: f64 = 3.0;
/// Libellé ou compte différent du précédent.
const SWITCH_COST: f64 = 0.5;
/// Part des opérations tombant n'importe où dans la tolérance.
const STRAY: f64 = 0.1;
/// Décalage de week-end reconnu.
const WEEKEND_COST: f64 = 0.2;

/// Chaîne trouvée : rangs dans la liste de points, preuve accumulée.
#[derive(Debug, Clone)]
pub(super) struct Chain {
    pub cadence: Cadence,
    pub score: f64,
    pub points: Vec<usize>,
}

/// Nombre de jours civils depuis l'époque Delphi → (année × 12 + mois0, jour).
fn civil(date: i32) -> (i32, u8) {
    // Algorithme de Howard Hinnant ; 25 569 jours séparent les deux époques.
    let z = date as i64 - 25_569 + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = (doy - (153 * mp + 2) / 5 + 1) as u8;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    ((year * 12 + month - 1) as i32, day)
}

/// Date du jour `day` (ramené à la fin du mois) d'un mois compté depuis l'an 0.
pub(super) fn date_in_month(month: i32, day: u8) -> i32 {
    let day = day.clamp(1, days_in_month(month)) as i64;
    let (y, m) = (month.div_euclid(12) as i64, month.rem_euclid(12) as i64 + 1);
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y.rem_euclid(400);
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    (era * 146_097 + doe - 719_468 + 25_569) as i32
}

fn days_in_month(month: i32) -> u8 {
    let (y, m) = (month.div_euclid(12), month.rem_euclid(12));
    match m {
        3 | 5 | 8 | 10 => 30,
        1 if y % 4 == 0 && (y % 100 != 0 || y % 400 == 0) => 29,
        1 => 28,
        _ => 31,
    }
}

/// Jour de la semaine (lundi = 0) : le 30/12/1899 était un samedi.
fn weekday(date: i32) -> u8 {
    (date + 5).rem_euclid(7) as u8
}

/// Écart ramené à zéro autant que les week-ends le permettent : un
/// prélèvement prévu le samedi passe le lundi (ou le vendredi), et le suivant
/// revient à sa date. Rend l'écart et le nombre de décalages utilisés.
fn weekend_shift(delta: i32, from: u8, to: u8) -> (i32, u32) {
    // Jours dont l'opération a pu être décalée : lundi, retard d'un ou deux
    // jours ; vendredi, avance d'un ou deux jours.
    let mut d = delta;
    let mut used = 0;
    let late = (if to == 0 { 2 } else { 0 }) + (if from == 4 { 2 } else { 0 });
    let early = (if to == 4 { 2 } else { 0 }) + (if from == 0 { 2 } else { 0 });
    if d > 0 && late > 0 {
        d = (d - late).max(0);
        used = 1;
    } else if d < 0 && early > 0 {
        d = (d + early).min(0);
        used = 1;
    }
    (d, used)
}

/// Écart entre la date de `to` et `k` périodes après `from`.
fn deviation(from: &Point, to: &Point, cadence: Cadence, k: i32) -> i32 {
    match cadence.months() {
        Some(months) => {
            let month = from.month + k * months as i32;
            let plain = to.date - date_in_month(month, from.day);
            if from.month_end {
                // Prévu en fin de mois : le 28 février annonce le 31 mars.
                let end = to.date - date_in_month(month, 31);
                if end.abs() < plain.abs() {
                    return end;
                }
            }
            plain
        }
        None => to.date - from.date - k * cadence.days(),
    }
}

/// Points triés par date, avec ce qu'il faut pour évaluer la banalité d'un
/// montant chez ce marchand.
struct Field<'a> {
    points: &'a [Point],
    span: f64,
    /// Groupe de montants identiques de chaque point et rang dans ce groupe.
    group: Vec<u32>,
    rank: Vec<u32>,
    members: Vec<Vec<u32>>,
    /// Nombre de points de montant voisin (de 60 % à 170 %).
    near: Vec<f64>,
}

const NEAR: f64 = 1.7;

impl<'a> Field<'a> {
    fn new(points: &'a [Point]) -> Self {
        let n = points.len();
        let mut order: Vec<u32> = (0..n as u32).collect();
        order.sort_unstable_by_key(|&i| (points[i as usize].amount, i));
        let mut group = vec![0u32; n];
        let mut groups = 0u32;
        let mut first = i64::MIN;
        for &i in &order {
            let a = points[i as usize].amount;
            if first == i64::MIN || a as f64 > first as f64 * SAME_AMOUNT {
                first = a;
                groups += 1;
            }
            group[i as usize] = groups - 1;
        }
        let mut members = vec![Vec::new(); groups as usize];
        let mut rank = vec![0u32; n];
        for i in 0..n {
            let list = &mut members[group[i] as usize];
            rank[i] = list.len() as u32;
            list.push(i as u32);
        }
        let sorted: Vec<i64> = order.iter().map(|&i| points[i as usize].amount).collect();
        let mut near = vec![0.0; n];
        for list in &members {
            let a = points[list[0] as usize].amount as f64;
            let lo = sorted.partition_point(|&x| (x as f64) < a / NEAR);
            let hi = sorted.partition_point(|&x| x as f64 <= a * NEAR);
            for &i in list {
                near[i as usize] = (hi - lo) as f64;
            }
        }
        let span = f64::from(points[n - 1].date - points[0].date);
        Self {
            points,
            span,
            group,
            rank,
            members,
            near,
        }
    }

    /// Meilleure chaîne d'une périodicité. `flexible` : montants variables
    /// attendus (énergie, téléphone).
    fn best(&self, shape: &Shape, flexible: bool) -> Option<Chain> {
        let points = self.points;
        let n = points.len();
        let period = shape.cadence.days();
        let span = self.span + f64::from(period);
        let q = (-1.0 / shape.spread).exp();
        let peak = (1.0 - q) / (1.0 + q);
        let width = f64::from(2 * shape.tolerance + 1);
        // À la semaine, même un achat d'habitude tombe souvent le bon jour.
        let habit = if shape.strict { 0.6 } else { 0.0 };
        let density: Vec<f64> = (0..=shape.tolerance)
            .map(|d| ((1.0 - STRAY) * peak * q.powi(d) + STRAY / width).ln() - habit)
            .collect();
        let log_span = span.ln();
        let mut score = vec![0.0f64; n];
        let mut previous = vec![u32::MAX; n];
        let mut depth = vec![0u32; n];
        let mut best: Option<(f64, usize)> = None;
        // Trop d'achats de montant voisin : seul un montant identique peut
        // encore distinguer un abonnement.
        let crowded = 2.5 * span / f64::from(period);
        let consider = |i: usize,
                        j: usize,
                        k: i32,
                        same: bool,
                        score: &mut [f64],
                        previous: &mut [u32],
                        depth: &mut [u32]| {
            let (from, to) = (&points[j], &points[i]);
            let raw = deviation(from, to, shape.cadence, k);
            if raw.abs() > shape.tolerance + 2 {
                return;
            }
            let (d, used) = weekend_shift(raw, from.weekday, to.weekday);
            if d.abs() > shape.tolerance {
                return;
            }
            let mut link = density[d.unsigned_abs() as usize] - f64::from(used) * WEEKEND_COST;
            link -= f64::from(k - 1) * SKIP_COST;
            if same {
                let count = self.members[self.group[i] as usize].len() as f64;
                let intruders = f64::from(self.rank[i] - self.rank[j] - 1);
                link += log_span - count.ln() + SAME_AMOUNT_BONUS
                    - (intruders * INTRUDER_COST).min(6.0);
            } else {
                let ratio = (to.amount as f64 / from.amount as f64).ln().abs();
                let near = self.near[i];
                let gap = f64::from(to.date - from.date);
                let intruders = (near / span * gap - 1.0).max(0.0);
                link += log_span - near.ln() - (intruders * INTRUDER_COST).min(6.0);
                link += if ratio <= NEAR.ln() {
                    if flexible {
                        -0.1 - 0.8 * ratio
                    } else {
                        -0.4 - 2.5 * ratio
                    }
                } else if flexible && ratio <= 1.4 {
                    -0.8 - 0.8 * ratio
                } else if to.amount > from.amount && ratio <= 3.0 && depth[j] < 3 {
                    // Offre de lancement (« 1 € le premier mois ») : en
                    // début de série seulement. Plus tard, c'est un autre
                    // achat, ou une formule annuelle.
                    -3.5
                } else {
                    return;
                };
                let beside = |other: Option<&u32>, date: i32| {
                    other
                        .is_some_and(|&m| (points[m as usize].date - date).abs() <= shape.tolerance)
                };
                let old = &self.members[self.group[j] as usize];
                let new = &self.members[self.group[i] as usize];
                if beside(old.get(self.rank[j] as usize + 1), to.date) {
                    link -= PARALLEL_COST;
                }
                if self.rank[i] > 0 && beside(new.get(self.rank[i] as usize - 1), from.date) {
                    link -= PARALLEL_COST;
                }
            }
            if from.signature != to.signature {
                link -= SWITCH_COST;
            }
            if from.account != to.account {
                link -= SWITCH_COST;
            }
            let total = score[j] + link;
            if total > score[i] {
                score[i] = total;
                previous[i] = j as u32;
                depth[i] = depth[j] + 1;
            }
        };
        // Un montant si courant qu'aucun maillon ne peut rien prouver : on
        // passe, ce qui évite l'essentiel du travail chez les gros marchands.
        let promise = |count: f64, bonus: f64| density[0] + log_span - count.ln() + bonus;
        for i in 0..n {
            let count = self.members[self.group[i] as usize].len() as f64;
            let same_promise = promise(count, SAME_AMOUNT_BONUS);
            let near_promise = if shape.strict || self.near[i] > crowded {
                0.0
            } else {
                promise(self.near[i], 0.0)
            };
            for k in 1..=shape.skips + 1 {
                let cost = f64::from(k - 1) * SKIP_COST;
                // Un maillon qui coûte peut quand même relier deux belles
                // moitiés (impôt payé dix mois sur douze).
                let useful = |promise: f64| promise > 0.0 && promise + 6.0 > cost;
                let (same_useful, near_useful) = (useful(same_promise), useful(near_promise));
                if !same_useful && !near_useful {
                    break;
                }
                let center = points[i].date - k * period;
                // Les mois n'ont pas tous la même longueur.
                let slack = shape.tolerance
                    + 2
                    + if shape.cadence.months().is_some() {
                        3
                    } else {
                        0
                    };
                let (lo, hi) = (center - slack, center + slack);
                let list: &[u32] = if same_useful {
                    &self.members[self.group[i] as usize][..self.rank[i] as usize]
                } else {
                    &[]
                };
                let start = list.partition_point(|&j| points[j as usize].date < lo);
                for &j in &list[start..] {
                    let j = j as usize;
                    if points[j].date > hi {
                        break;
                    }
                    consider(i, j, k, true, &mut score, &mut previous, &mut depth);
                }
                if !near_useful {
                    continue;
                }
                let start = points[..i].partition_point(|p| p.date < lo);
                for j in start..i {
                    if points[j].date > hi {
                        break;
                    }
                    if self.group[j] != self.group[i] {
                        consider(i, j, k, false, &mut score, &mut previous, &mut depth);
                    }
                }
            }
            if score[i] > 0.0 && best.is_none_or(|(s, _)| score[i] > s) {
                best = Some((score[i], i));
            }
        }
        let (total, mut at) = best?;
        let mut chain = vec![at];
        while previous[at] != u32::MAX {
            at = previous[at] as usize;
            chain.push(at);
        }
        chain.reverse();
        // Plus il y a d'opérations, plus une belle chaîne peut naître du
        // hasard ; et une chaîne qui dérive sans jour fixe est suspecte.
        let choice = ((n - chain.len() + 1) as f64).ln();
        let drift = (5.0 + chain.len() as f64)
            * (0.75 - steadiness(points, &chain, shape.cadence)).max(0.0);
        Some(Chain {
            cadence: shape.cadence,
            score: total - choice - shape.handicap - drift,
            points: chain,
        })
    }
}

/// Part des opérations proches de leur jour habituel (ou, à défaut, d'un
/// intervalle constant comme « tous les 30 jours »).
fn steadiness(points: &[Point], chain: &[usize], cadence: Cadence) -> f64 {
    if chain.len() < 4 {
        return 1.0;
    }
    if cadence.months().is_none() {
        // Même jour de la semaine (un jour d'écart compte à moitié) ; la phase peut changer une
        // fois (nouveau créneau), d'où la comparaison de proche en proche.
        let period = cadence.days();
        let steady: f64 = chain
            .windows(4)
            .map(|w| {
                let gap = points[w[3]].date - points[w[0]].date;
                let rest = gap.rem_euclid(period);
                match rest.min(period - rest) {
                    0 => 1.0,
                    1 => 0.5,
                    _ => 0.0,
                }
            })
            .sum();
        return steady / (chain.len() - 3) as f64;
    }
    let days = anchor_day(chain.iter().map(|&i| &points[i]));
    let near = chain
        .iter()
        .filter(|&&i| distance_to_day(&points[i], days).abs() <= 3)
        .count();
    let by_day = near as f64 / chain.len() as f64;
    let mut gaps: Vec<i32> = chain
        .windows(2)
        .map(|w| points[w[1]].date - points[w[0]].date)
        .collect();
    gaps.sort_unstable();
    let median = gaps[gaps.len() / 2];
    let constant = gaps.iter().filter(|&&g| (g - median).abs() <= 1).count();
    by_day.max(constant as f64 / gaps.len() as f64)
}

/// Écart au jour `day` du mois le plus proche, week-ends déduits.
fn distance_to_day(p: &Point, day: u8) -> i32 {
    (-1..=1)
        .map(|m| p.date - date_in_month(p.month + m, day))
        .map(|d| match (d, p.weekday) {
            (1..=2, 0) | (-2..=-1, 4) => 0,
            _ => d,
        })
        .min_by_key(|d| d.abs())
        .unwrap_or(0)
}

/// Jour du mois qui explique le mieux les dates (31 : fin de mois).
pub(super) fn anchor_day<'a>(points: impl Iterator<Item = &'a Point>) -> u8 {
    let list: Vec<&Point> = points.collect();
    let recent = &list[list.len().saturating_sub(18)..];
    (1..=31u8)
        .min_by_key(|&day| {
            let cost: i32 = recent
                .iter()
                .map(|p| {
                    let d = distance_to_day(p, day).abs().min(8) * 10;
                    // Un jour exact l'emporte sur un décalage de week-end.
                    let exact = p.date == date_in_month(p.month, day);
                    d + if exact { 0 } else { 3 }
                })
                .sum();
            // À égalité, la fin de mois l'emporte sur le 30 ou le 28.
            (cost, if day == 31 { 0 } else { day })
        })
        .unwrap_or(1)
}

/// Nombre de maillons à l'heure (à trois jours près, week-ends déduits) et
/// d'échéances manquantes d'une série.
pub(super) fn punctuality(points: &[Point], cadence: Cadence) -> (usize, usize) {
    let tolerance = if cadence.months().is_some() { 3 } else { 1 };
    let (mut on_time, mut missed) = (0, 0);
    for w in points.windows(2) {
        let k = periods_between(&w[0], &w[1], cadence);
        let (d, _) = weekend_shift(
            deviation(&w[0], &w[1], cadence, k),
            w[0].weekday,
            w[1].weekday,
        );
        if d.abs() <= tolerance {
            on_time += 1;
        }
        missed += (k - 1).max(0) as usize;
    }
    (on_time, missed)
}

/// Nombre de périodes (au moins une) entre deux opérations.
pub(super) fn periods_between(from: &Point, to: &Point, cadence: Cadence) -> i32 {
    let days = f64::from(to.date - from.date);
    ((days / cadence.exact_days()).round() as i32).max(1)
}

/// Meilleure chaîne, toutes périodicités confondues ; `weeks` : cherche aussi
/// les rythmes en semaines.
pub(super) fn best_chain(points: &[Point], flexible: bool, weeks: bool) -> Option<Chain> {
    if points.len() < 2 {
        return None;
    }
    let field = Field::new(points);
    SHAPES
        .iter()
        .filter(|s| weeks || s.cadence.months().is_some())
        .filter_map(|s| field.best(s, flexible))
        .max_by(|a, b| a.score.total_cmp(&b.score))
}

/// Écart entre `to` et une période après `from`, pour rapprocher deux séries.
pub(super) fn handover(from: &Point, to: &Point, cadence: Cadence) -> i32 {
    let k = periods_between(from, to, cadence);
    let (d, _) = weekend_shift(deviation(from, to, cadence, k), from.weekday, to.weekday);
    d
}

/// Mois sans échéance chaque année : 2 pour un impôt prélevé de janvier à
/// octobre. Rend aussi si la dernière opération est celle qui précède cette
/// coupure. Il faut l'avoir vue deux fois.
pub(super) fn yearly_break(points: &[Point], cadence: Cadence) -> (i32, bool) {
    let last = points[points.len() - 1];
    if cadence != Cadence::Monthly {
        return (0, false);
    }
    let gaps: Vec<(i32, i32)> = points
        .windows(2)
        .map(|w| {
            (
                w[0].month.rem_euclid(12),
                periods_between(&w[0], &w[1], cadence),
            )
        })
        .filter(|&(_, k)| (2..=3).contains(&k))
        .collect();
    let Some(&(month, k)) = gaps.last() else {
        return (0, false);
    };
    // Tous les ans au même endroit, et jamais ailleurs.
    if gaps.len() >= 2 && gaps.iter().all(|&g| g == (month, k)) {
        (k - 1, last.month.rem_euclid(12) == month)
    } else {
        (0, false)
    }
}

/// Date attendue après la dernière opération, `skipped` échéances étant
/// sautées d'habitude à ce moment de l'année.
pub(super) fn next_date(last: &Point, day: u8, cadence: Cadence, skipped: i32) -> i32 {
    match cadence.months() {
        Some(months) => {
            // Mois théorique de la dernière échéance (le 1er peut être celle
            // du 31 passée en retard).
            let month = (-1..=1)
                .map(|m| last.month + m)
                .min_by_key(|&m| (last.date - date_in_month(m, day)).abs())
                .unwrap_or(last.month);
            date_in_month(month + months as i32 * (1 + skipped), day)
        }
        None => last.date + cadence.days(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Date;
    use chrono::Datelike;

    #[test]
    fn calendar_matches_chrono() {
        for date in (-20_000..80_000).step_by(37) {
            let naive = Date(date).to_naive();
            let (month, day) = civil(date);
            assert_eq!(month, naive.year() * 12 + naive.month0() as i32);
            assert_eq!(u32::from(day), naive.day());
            assert_eq!(date_in_month(month, day), date);
            assert_eq!(
                u32::from(weekday(date)),
                naive.weekday().num_days_from_monday()
            );
        }
    }

    #[test]
    fn weekends_explain_small_shifts() {
        // Prévu samedi, passé lundi.
        assert_eq!(weekend_shift(2, 3, 0), (0, 1));
        // Le mois suivant, retour à la date normale.
        assert_eq!(weekend_shift(-2, 0, 2), (0, 1));
        // Un mercredi n'excuse rien.
        assert_eq!(weekend_shift(2, 1, 2), (2, 0));
    }

    #[test]
    fn month_end_is_recognised() {
        let days = [(2026, 1, 31), (2026, 2, 28), (2026, 3, 31), (2026, 4, 30)];
        let points: Vec<Point> = days
            .iter()
            .enumerate()
            .map(|(i, &(y, m, d))| {
                Point::new(Date::from_ymd(y, m, d).unwrap().0, 99_900, 0, 0, i as u32)
            })
            .collect();
        assert_eq!(anchor_day(points.iter()), 31);
        let next = next_date(points.last().unwrap(), 31, Cadence::Monthly, 0);
        assert_eq!(Some(Date(next)), Date::from_ymd(2026, 5, 31));
        assert_eq!(punctuality(&points, Cadence::Monthly), (3, 0));
    }
}
