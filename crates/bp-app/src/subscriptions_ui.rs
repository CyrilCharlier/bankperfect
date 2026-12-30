//! « Abonnements… » : dépenses régulières retrouvées dans l'historique, avec
//! leur coût ramené au mois, leurs hausses et leur état. La recherche
//! ([`bp_core::subscriptions`]) tourne dans un fil à part ; elle n'est refaite
//! que si le fichier ou le périmètre change.

use std::collections::HashSet;
use std::sync::{Arc, Mutex};

use bp_core::currencies::Rates;
use bp_core::filter::{Filters, Selection};
use bp_core::i18n::Lang;
use bp_core::model::{Amount, Date};
use bp_core::subscriptions::{self, Kind, Marks, Report, Status, Subscription, Total};
use bp_core::{tr, tr_mark, trn};
use egui::{Align, Color32, Key, RichText, Sense, vec2};
use egui_phosphor::regular as icon;

use crate::dialogs::{self, Choice};
use crate::document::OpenDoc;
use crate::format::money;
use crate::settings::shared::date;
use crate::theme::{Palette, palette};
use crate::tools::Outcome;
use crate::ui_kit;

type Job = Arc<Mutex<Option<Report>>>;

/// Ce dont dépend la liste : version du fichier, compte (`None` : tous),
/// langue, et modifications faites ici.
type Key4 = (u64, Option<usize>, Lang, u64);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Filter {
    Current,
    Subscriptions,
    Others,
    Increases,
    Ended,
    Ignored,
}

impl Filter {
    const ALL: [Filter; 6] = [
        Self::Current,
        Self::Subscriptions,
        Self::Others,
        Self::Increases,
        Self::Ended,
        Self::Ignored,
    ];

    fn label(self) -> &'static str {
        match self {
            Self::Current => tr!("En cours"),
            Self::Subscriptions => tr!("Abonnements"),
            Self::Others => tr!("Autres dépenses régulières"),
            Self::Increases => tr!("Hausses"),
            Self::Ended => tr!("Arrêtés"),
            Self::Ignored => tr!("Ignorés"),
        }
    }

    fn keeps(self, s: &Subscription) -> bool {
        match self {
            Self::Ignored => s.ignored,
            _ if s.ignored => false,
            Self::Ended => s.is_ended(),
            _ if s.is_ended() => false,
            Self::Current => true,
            Self::Subscriptions => s.kind == Kind::Subscription,
            Self::Others => s.kind != Kind::Subscription,
            Self::Increases => s.increase().is_some(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum View {
    List,
    BySubscription,
    ByCategory,
}

pub struct SubscriptionsForm {
    all_accounts: bool,
    view: View,
    filter: Filter,
    /// Dépense choisie, reconnue par sa dernière opération.
    selected: Option<u64>,
    job: Option<(Key4, Job)>,
    /// Liste affichée et ce dont elle dépend. L'ancienne reste visible
    /// pendant qu'une nouvelle recherche tourne.
    result: Option<(Key4, Report)>,
    /// Modifications faites depuis cette fenêtre.
    edits: u64,
    /// Ajout à l'échéancier à confirmer.
    confirm: Option<u64>,
    help: bool,
    message: Option<String>,
    error: Option<String>,
    rates: Rates,
}

impl Default for SubscriptionsForm {
    fn default() -> Self {
        Self {
            all_accounts: true,
            view: View::List,
            filter: Filter::Current,
            selected: None,
            job: None,
            result: None,
            edits: 0,
            confirm: None,
            help: false,
            message: None,
            error: None,
            rates: crate::currency_ui::saved_rates(),
        }
    }
}

const ROW_HEIGHT: f32 = 48.0;
const DETAIL_WIDTH: f32 = 320.0;

/// Dernière opération : elle désigne la dépense d'une recherche à l'autre.
fn id_of(s: &Subscription) -> u64 {
    s.operations.last().copied().unwrap_or_default()
}

pub(crate) fn kind_style(kind: Kind, pal: &Palette) -> (&'static str, Color32) {
    match kind {
        Kind::Subscription => (icon::REPEAT, pal.accent),
        Kind::Utilities => (icon::LIGHTNING, pal.warning),
        Kind::Housing => (icon::HOUSE_LINE, pal.positive),
        Kind::Insurance => (icon::SHIELD_CHECK, pal.pointed),
        Kind::Loan => (icon::BANK, pal.violet),
        Kind::Tax => (icon::SCALES, pal.negative),
        Kind::Other => (icon::ARROWS_CLOCKWISE, pal.muted),
    }
}

fn status_color(s: &Subscription, pal: &Palette) -> Color32 {
    if s.ignored || s.status == Status::Ended {
        pal.muted
    } else if s.status == Status::Late || s.increase().is_some() {
        pal.warning
    } else {
        pal.positive
    }
}

impl SubscriptionsForm {
    /// Lance la recherche si la liste n'est plus à jour, et reçoit la
    /// précédente si elle est finie.
    fn update(&mut self, ctx: &egui::Context, doc: &OpenDoc) {
        let key: Key4 = (
            doc.revision(),
            (!self.all_accounts).then_some(doc.account),
            bp_core::i18n::lang(),
            self.edits,
        );
        if let Some((k, job)) = &self.job
            && let Some(report) = job.lock().ok().and_then(|mut g| g.take())
        {
            self.result = Some((*k, report));
            self.job = None;
        }
        let known = self.result.as_ref().is_some_and(|(k, _)| *k == key);
        if known || self.job.is_some() {
            return;
        }
        let job: Job = Arc::new(Mutex::new(None));
        let slot = job.clone();
        let document = doc.document.clone();
        let account = key.1;
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let report = subscriptions::detect(&document, account, Date::today());
            if let Ok(mut guard) = slot.lock() {
                *guard = Some(report);
            }
            ctx.request_repaint();
        });
        self.job = Some((key, job));
    }

    pub fn show(&mut self, ctx: &egui::Context, doc: &mut OpenDoc) -> Outcome {
        self.update(ctx, doc);
        let mut outcome = Outcome::Keep;
        let width = ui_kit::dialog_width(ctx, 0.9, 860.0, 1400.0);
        let height = ui_kit::dialog_height(ctx, 0.88).max(560.0);
        let report = self
            .result
            .as_ref()
            .map(|(_, r)| r.clone())
            .unwrap_or_default();
        let overlay = self.confirm.is_some();
        dialogs::modal(ctx, "subscriptions").show(ctx, |ui| {
            ui.set_width(width);
            ui.set_height(height);
            let pal = palette(ui);
            dialogs::header(
                ui,
                icon::REPEAT,
                pal.accent,
                tr!("Abonnements et dépenses régulières"),
            );
            self.toolbar(ui, &pal);
            ui.add_space(12.0);
            let currency = doc.current_account().currency.clone();
            self.totals(ui, &report, &currency, width, &pal);
            ui.add_space(12.0);
            self.filters(ui, &report, &pal);
            ui.add_space(8.0);
            let top = ui.cursor().top() - ui.min_rect().top();
            let body = (height - top - 58.0).max(200.0);
            ui.allocate_ui_with_layout(
                vec2(width, body),
                egui::Layout::top_down(Align::Min),
                |ui| {
                    ui.set_min_size(vec2(width, body));
                    if self.help {
                        help(ui, width, body, &pal);
                    } else if self.result.is_none() {
                        empty(ui, icon::HOURGLASS, tr!("Recherche en cours…"), &pal);
                    } else if let Some(o) =
                        self.body(ui, doc, &report, &currency, vec2(width, body), &pal)
                    {
                        outcome = o;
                    }
                },
            );
            self.footer(ui, doc, &report, overlay, &mut outcome, &pal);
        });
        self.confirmation(ctx, doc, &report);
        outcome
    }

    fn toolbar(&mut self, ui: &mut egui::Ui, pal: &Palette) {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 14.0;
            ui_kit::segmented(
                ui,
                &mut self.all_accounts,
                &[
                    (true, "", tr!("Tous les comptes"), pal.accent),
                    (false, "", tr!("Compte affiché"), pal.accent),
                ],
                32.0,
                Some(290.0),
            );
            if ui_kit::segmented(
                ui,
                &mut self.view,
                &[
                    (View::List, icon::LIST, tr!("Liste"), pal.accent),
                    (
                        View::BySubscription,
                        icon::CHART_BAR_HORIZONTAL,
                        tr!("Coûts"),
                        pal.accent,
                    ),
                    (
                        View::ByCategory,
                        icon::CHART_DONUT,
                        tr!("Catégories"),
                        pal.accent,
                    ),
                ],
                32.0,
                Some(390.0),
            ) {
                self.help = false;
            }
            ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
                let button = egui::Button::new(format!("{}  {}", icon::QUESTION, tr!("Aide")))
                    .selected(self.help)
                    .min_size(vec2(84.0, 32.0));
                if ui.add(button).clicked() {
                    self.help = !self.help;
                }
            });
        });
    }

    /// Coûts en cours : abonnements d'un côté, autres charges de l'autre.
    fn totals(
        &self,
        ui: &mut egui::Ui,
        report: &Report,
        currency: &str,
        width: f32,
        pal: &Palette,
    ) {
        let sum = |wanted: bool| -> Total {
            subscriptions::total(
                report
                    .items
                    .iter()
                    .filter(|s| (s.kind == Kind::Subscription) == wanted),
                currency,
                Some(&self.rates),
            )
        };
        let gap = 14.0;
        let card_width = (width - gap) / 2.0;
        ui.horizontal_top(|ui| {
            ui.spacing_mut().item_spacing.x = gap;
            for (glyph, color, title, total) in [
                (icon::REPEAT, pal.accent, tr!("Abonnements"), sum(true)),
                (
                    icon::ARROWS_CLOCKWISE,
                    pal.violet,
                    tr!("Autres dépenses régulières"),
                    sum(false),
                ),
            ] {
                ui_kit::card(ui, card_width, |ui| {
                    ui.horizontal(|ui| {
                        ui.label(RichText::new(glyph).size(24.0).color(color));
                        ui.add_space(6.0);
                        ui.vertical(|ui| {
                            ui.spacing_mut().item_spacing.y = 3.0;
                            ui.label(
                                RichText::new(format!("{title} · {}", total.count))
                                    .color(pal.muted),
                            );
                            ui.horizontal(|ui| {
                                ui.label(
                                    RichText::new(tr!(
                                        "{} par mois",
                                        money(total.monthly, currency)
                                    ))
                                    .size(19.0)
                                    .family(crate::theme::semibold()),
                                );
                                ui.label(
                                    RichText::new(tr!(
                                        "soit {} par an",
                                        money(total.annual, currency)
                                    ))
                                    .color(pal.fg_dark),
                                );
                            });
                            if !total.left_out.is_empty() {
                                let list: Vec<String> =
                                    total.left_out.iter().map(|(c, a)| money(*a, c)).collect();
                                ui.label(
                                    RichText::new(tr!(
                                        "Hors total, faute de cours : {} par mois",
                                        list.join(", ")
                                    ))
                                    .size(12.0)
                                    .color(pal.warning),
                                );
                            }
                        });
                    });
                });
            }
        });
    }

    fn filters(&mut self, ui: &mut egui::Ui, report: &Report, pal: &Palette) {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            for filter in Filter::ALL {
                let count = report.items.iter().filter(|s| filter.keeps(s)).count();
                if count == 0 && !matches!(filter, Filter::Current) && filter != self.filter {
                    continue;
                }
                let color = match filter {
                    Filter::Increases => pal.warning,
                    Filter::Ended | Filter::Ignored => pal.muted,
                    _ => pal.accent,
                };
                let text = format!("{} · {count}", filter.label());
                if ui_kit::pill_button(ui, &text, color, filter == self.filter).clicked() {
                    self.filter = filter;
                    self.help = false;
                }
            }
        });
    }

    fn body(
        &mut self,
        ui: &mut egui::Ui,
        doc: &mut OpenDoc,
        report: &Report,
        currency: &str,
        size: egui::Vec2,
        pal: &Palette,
    ) -> Option<Outcome> {
        let shown: Vec<&Subscription> = report
            .items
            .iter()
            .filter(|s| self.filter.keeps(s))
            .collect();
        if shown.is_empty() {
            let text = if report.items.is_empty() {
                tr!("Aucune dépense régulière dans cet historique.")
            } else {
                tr!("Rien dans cette liste.")
            };
            empty(ui, icon::REPEAT, text, pal);
            return None;
        }
        if self.view != View::List {
            self.chart(ui, doc, &shown, currency, size, pal);
            return None;
        }
        if !shown.iter().any(|s| Some(id_of(s)) == self.selected) {
            self.selected = Some(id_of(shown[0]));
        }
        let gap = 18.0;
        let list_width = size.x - DETAIL_WIDTH - gap;
        let mut outcome = None;
        ui.horizontal_top(|ui| {
            ui.spacing_mut().item_spacing.x = gap;
            ui.allocate_ui_with_layout(
                vec2(list_width, size.y),
                egui::Layout::top_down(Align::Min),
                |ui| {
                    if let Some(s) = self.list(ui, doc, &shown, vec2(list_width, size.y), pal) {
                        outcome = Some(show_operations(doc, s));
                    }
                },
            );
            ui.allocate_ui_with_layout(
                vec2(DETAIL_WIDTH, size.y),
                egui::Layout::top_down(Align::Min),
                |ui| {
                    let selected = shown
                        .iter()
                        .copied()
                        .find(|s| Some(id_of(s)) == self.selected);
                    if let Some(s) = selected
                        && let Some(o) = self.detail(ui, doc, s, size.y, pal)
                    {
                        outcome = Some(o);
                    }
                },
            );
        });
        outcome
    }

    /// Liste ; rend la dépense double-cliquée.
    fn list<'a>(
        &mut self,
        ui: &mut egui::Ui,
        doc: &OpenDoc,
        shown: &[&'a Subscription],
        size: egui::Vec2,
        pal: &Palette,
    ) -> Option<&'a Subscription> {
        const CADENCE: f32 = 110.0;
        const AMOUNT: f32 = 104.0;
        const STATUS: f32 = 122.0;
        const STATUS_GAP: f32 = 14.0;
        // Montant de l'échéance : retiré quand la liste est étroite, il est
        // dans le détail.
        let with_amount = size.x >= 720.0;
        let gap = 10.0;
        let inner = size.x - 14.0;
        let mut name = inner - 46.0 - CADENCE - AMOUNT - STATUS - 3.0 * gap - STATUS_GAP;
        if with_amount {
            name -= AMOUNT + gap;
        }
        let head = |ui: &mut egui::Ui, w: f32, align: Align, text: &str| {
            ui_kit::cell(
                ui,
                w,
                align,
                RichText::new(text).size(12.0).color(pal.muted),
            );
        };
        ui.horizontal(|ui| {
            ui.set_height(22.0);
            ui.spacing_mut().item_spacing.x = gap;
            ui.add_space(46.0);
            head(ui, name, Align::Min, tr!("Dépense"));
            head(ui, CADENCE, Align::Min, tr!("Rythme"));
            if with_amount {
                head(ui, AMOUNT, Align::Max, tr!("Montant"));
            }
            head(ui, AMOUNT, Align::Max, tr!("Coût mensuel"));
            ui.add_space(STATUS_GAP);
            head(ui, STATUS, Align::Min, tr!("État"));
        });
        let mut opened = None;
        let many = doc.document.accounts.len() > 1 && self.all_accounts;
        egui::ScrollArea::vertical()
            .id_salt(("subscriptions_list", self.filter as u8))
            .max_height(size.y - 30.0)
            .auto_shrink([false, false])
            .show_rows(ui, ROW_HEIGHT, shown.len(), |ui, range| {
                for s in &shown[range] {
                    let (rect, response) = ui.allocate_exact_size(
                        vec2(ui.available_width(), ROW_HEIGHT),
                        Sense::click(),
                    );
                    response.widget_info(|| {
                        egui::WidgetInfo::selected(
                            egui::WidgetType::SelectableLabel,
                            true,
                            self.selected == Some(id_of(s)),
                            &s.label,
                        )
                    });
                    let selected = self.selected == Some(id_of(s));
                    if selected || response.hovered() {
                        let fill = if selected {
                            pal.accent.gamma_multiply(0.14)
                        } else {
                            pal.bg_highlight.gamma_multiply(0.6)
                        };
                        ui.painter().rect_filled(rect, 9.0, fill);
                    }
                    if response.clicked() {
                        self.selected = Some(id_of(s));
                    }
                    if response.double_clicked() {
                        opened = Some(*s);
                    }
                    let faded = s.ignored || s.is_ended();
                    let fg = if faded { pal.muted } else { pal.fg };
                    let (glyph, color) = kind_style(s.kind, pal);
                    ui.painter().text(
                        rect.left_center() + vec2(23.0, 0.0),
                        egui::Align2::CENTER_CENTER,
                        glyph,
                        egui::FontId::proportional(18.0),
                        if faded { pal.muted } else { color },
                    );
                    // Les deux lignes du nom, puis les colonnes.
                    let mut parts = vec![s.kind.label().to_string()];
                    if many {
                        parts.push(doc.document.accounts[s.account].name.clone());
                    }
                    if s.scheduled {
                        parts.push(tr!("dans l'échéancier").into());
                    }
                    let mut x = rect.left() + 46.0;
                    let y = rect.center().y;
                    let title = ui_kit::one_line(
                        ui,
                        s.label.clone(),
                        egui::FontId::new(14.0, crate::theme::medium()),
                        fg,
                        name,
                    );
                    ui.painter()
                        .galley(egui::pos2(x, y - title.size().y), title, fg);
                    let sub = ui_kit::one_line(
                        ui,
                        parts.join(" · "),
                        egui::FontId::proportional(12.0),
                        pal.muted,
                        name,
                    );
                    ui.painter().galley(egui::pos2(x, y + 2.0), sub, pal.muted);
                    x += name + gap;
                    let text = |x: f32, w: f32, right: bool, text: String, color: Color32| {
                        let g =
                            ui_kit::one_line(ui, text, egui::FontId::proportional(13.5), color, w);
                        let left = if right { x + w - g.size().x } else { x };
                        ui.painter()
                            .galley(egui::pos2(left, y - g.size().y / 2.0), g, color);
                    };
                    text(x, CADENCE, false, s.cadence.label().into(), pal.fg_dark);
                    x += CADENCE + gap;
                    if with_amount {
                        text(x, AMOUNT, true, amount_text(s), pal.fg_dark);
                        x += AMOUNT + gap;
                    }
                    text(x, AMOUNT, true, money(s.monthly, &s.currency), fg);
                    x += AMOUNT + gap + STATUS_GAP;
                    text(
                        x,
                        STATUS,
                        false,
                        subscriptions::status_label(s),
                        status_color(s, pal),
                    );
                }
            });
        opened
    }

    /// Volet de la dépense choisie.
    fn detail(
        &mut self,
        ui: &mut egui::Ui,
        doc: &mut OpenDoc,
        s: &Subscription,
        height: f32,
        pal: &Palette,
    ) -> Option<Outcome> {
        let mut outcome = None;
        let inner = DETAIL_WIDTH - 2.0 * ui_kit::CARD_PADDING - 2.0;
        ui_kit::card(ui, DETAIL_WIDTH, |ui| {
            let actions = 2.0 * 34.0 + 8.0;
            let body = height - 2.0 * ui_kit::CARD_PADDING - 2.0 - actions - 12.0;
            egui::ScrollArea::vertical()
                .id_salt("subscriptions_detail")
                .max_height(body)
                .min_scrolled_height(body)
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    ui.set_max_width(inner - 10.0);
                    ui.label(
                        RichText::new(&s.label)
                            .size(16.0)
                            .family(crate::theme::semibold()),
                    );
                    ui.add_space(8.0);
                    self.kind_choice(ui, doc, s, inner - 10.0, pal);
                    ui.add_space(10.0);
                    for (label, value) in facts(s, doc) {
                        ui.horizontal(|ui| {
                            ui.set_height(20.0);
                            ui_kit::cell(
                                ui,
                                100.0,
                                Align::Min,
                                RichText::new(label).color(pal.muted),
                            );
                            let w = ui.available_width();
                            ui_kit::cell(ui, w, Align::Min, RichText::new(value));
                        });
                    }
                    if !s.changes.is_empty() {
                        ui.add_space(10.0);
                        ui_kit::caption(ui, icon::TREND_UP, tr!("Tarifs"));
                        for c in s.changes.iter().rev().take(6) {
                            let color = if c.is_increase() {
                                pal.warning
                            } else {
                                pal.positive
                            };
                            let text = format!(
                                "{} : {} → {}  ({:+.0} %)",
                                date(c.date),
                                money(c.from, &s.currency),
                                money(c.to, &s.currency),
                                c.percent()
                            );
                            ui.label(RichText::new(text).size(13.0).color(color));
                        }
                    }
                    ui.add_space(10.0);
                    ui_kit::caption(ui, icon::DETECTIVE, tr!("Pourquoi cette dépense ?"));
                    for reason in reasons(s) {
                        ui.label(
                            RichText::new(format!("•  {reason}"))
                                .size(13.0)
                                .color(pal.fg_dark),
                        );
                    }
                });
            ui.add_space(12.0);
            ui.spacing_mut().item_spacing.y = 8.0;
            let size = vec2(inner, 34.0);
            let show = format!("{}  {}", icon::FUNNEL, tr!("Voir les opérations"));
            if ui.add(egui::Button::new(show).min_size(size)).clicked() {
                outcome = Some(show_operations(doc, s));
            }
            let half = vec2((inner - 8.0) / 2.0, 34.0);
            let mut toggle = false;
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                let (label, tip) = if s.scheduled {
                    (tr!("Planifiée"), tr!("Déjà dans l'échéancier"))
                } else {
                    (tr!("Échéancier…"), tr!("Ajouter à l'échéancier"))
                };
                let add = egui::Button::new(format!("{}  {label}", icon::CALENDAR_PLUS));
                if ui
                    .add_enabled(!s.scheduled && !s.is_ended(), add.min_size(half))
                    .on_hover_text(tip)
                    .on_disabled_hover_text(tip)
                    .clicked()
                {
                    self.confirm = Some(id_of(s));
                }
                let (glyph, label, tip) = if s.ignored {
                    (
                        icon::ARROW_COUNTER_CLOCKWISE,
                        tr!("Rétablir"),
                        tr!("Remettre dans la liste et dans les totaux"),
                    )
                } else {
                    (
                        icon::EYE_SLASH,
                        tr!("Ignorer"),
                        tr!("Ce n'est pas une dépense régulière : la retirer des totaux"),
                    )
                };
                let ignore = egui::Button::new(format!("{glyph}  {label}")).min_size(half);
                toggle = ui.add(ignore).on_hover_text(tip).clicked();
            });
            if toggle {
                self.mark(doc, |marks| marks.set_ignored(s, !s.ignored));
                self.message = Some(if s.ignored {
                    tr!("« {} » est de nouveau suivie", s.label)
                } else {
                    tr!("« {} » est ignorée (voir la liste « Ignorés »)", s.label)
                });
            }
        });
        outcome
    }

    /// Nature de la dépense, corrigeable.
    fn kind_choice(
        &mut self,
        ui: &mut egui::Ui,
        doc: &mut OpenDoc,
        s: &Subscription,
        width: f32,
        pal: &Palette,
    ) {
        let name = |kind: Kind| format!("{}  {}", kind_style(kind, pal).0, kind.label());
        let mut kind = s.kind;
        ui_kit::Combo::new("subscriptions_kind")
            .width(width - 8.0)
            .selected_text(name(kind))
            .show_ui(ui, |ui| {
                for k in Kind::ALL {
                    ui.selectable_value(&mut kind, k, name(k));
                }
            });
        if kind != s.kind {
            self.mark(doc, |marks| marks.set_kind(s, Some(kind)));
        }
    }

    /// Enregistre un avis dans le fichier (annulable) et relance la recherche.
    fn mark(&mut self, doc: &mut OpenDoc, change: impl FnOnce(&mut Marks)) {
        let mut marks = Marks::load(&doc.document);
        change(&mut marks);
        doc.snapshot_features(tr_mark!("abonnements"));
        match marks.save(&mut doc.document) {
            Ok(()) => {
                doc.dirty = true;
                self.error = None;
            }
            Err(e) => self.error = Some(e.to_string()),
        }
        self.edits += 1;
    }

    fn confirmation(&mut self, ctx: &egui::Context, doc: &mut OpenDoc, report: &Report) {
        let Some(id) = self.confirm else {
            return;
        };
        let Some(index) = report.items.iter().position(|s| id_of(s) == id) else {
            self.confirm = None;
            return;
        };
        let s = &report.items[index];
        let today = Date::today();
        let Some(schedule) = subscriptions::to_schedule(&doc.document, s, today) else {
            self.confirm = None;
            return;
        };
        let message = tr!(
            "« {} », {} ({}), sera ajoutée au compte « {} » à partir du {}. L'opération sera \
             insérée automatiquement à chaque échéance ; vous pourrez tout modifier dans \
             l'échéancier.",
            s.label,
            money(schedule.amount, &s.currency),
            s.cadence.label().to_lowercase(),
            doc.document.accounts[s.account].name,
            date(schedule.next_date)
        );
        match dialogs::confirm(
            ctx,
            "subscriptions_add",
            icon::CALENDAR_PLUS,
            tr!("Ajouter à l'échéancier ?"),
            &message,
            tr!("Ajouter"),
            None,
            false,
        ) {
            Choice::Pending => return,
            Choice::Yes => {
                doc.snapshot_features(tr_mark!("échéancier"));
                match subscriptions::add_to_scheduler(
                    &mut doc.document,
                    &report.items,
                    index,
                    today,
                ) {
                    Ok(added) => {
                        doc.dirty |= added;
                        self.error = None;
                        self.message = Some(if added {
                            tr!("« {} » est dans l'échéancier", s.label)
                        } else {
                            tr!("« {} » y était déjà", s.label)
                        });
                    }
                    Err(e) => self.error = Some(e.to_string()),
                }
                self.edits += 1;
            }
            Choice::No | Choice::Cancel => {}
        }
        self.confirm = None;
    }

    fn chart(
        &self,
        ui: &mut egui::Ui,
        doc: &OpenDoc,
        shown: &[&Subscription],
        currency: &str,
        size: egui::Vec2,
        pal: &Palette,
    ) {
        // Coût mensuel dans la devise du compte affiché ; sans cours connu,
        // la dépense ne peut pas être comparée.
        let monthly = |s: &Subscription| {
            subscriptions::convert(s.monthly, &s.currency, currency, Some(&self.rates))
                .map(|a| a.as_f64())
        };
        let format = |v: f64| {
            tr!(
                "{} / mois",
                money(Amount((v * Amount::SCALE as f64).round() as i64), currency)
            )
        };
        let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
        if self.view == View::BySubscription {
            let rows: Vec<(&Subscription, f64)> = shown
                .iter()
                .filter_map(|s| Some((*s, monthly(s)?)))
                .collect();
            cost_bars(ui, rect, &rows, &format, pal);
            return;
        }
        let mut points: Vec<(String, f64)> = Vec::new();
        for s in shown {
            let Some(value) = monthly(s) else {
                continue;
            };
            let name = s
                .category
                .and_then(|c| doc.document.category_label(c))
                .unwrap_or_else(|| tr!("Sans catégorie").into());
            match points.iter_mut().find(|(n, _)| *n == name) {
                Some((_, sum)) => *sum += value,
                None => points.push((name, value)),
            }
        }
        crate::charts_ui::donut(ui, rect, &points, &format, pal, 1.0);
    }

    fn footer(
        &mut self,
        ui: &mut egui::Ui,
        doc: &OpenDoc,
        report: &Report,
        overlay: bool,
        outcome: &mut Outcome,
        pal: &Palette,
    ) {
        let pick = egui::Id::new("subscriptions_csv");
        if let Some(path) = crate::file_picker::chosen(ui.ctx(), pick) {
            let items = report.items.iter().filter(|s| self.filter.keeps(s));
            let csv = subscriptions::csv(&doc.document, items);
            match std::fs::write(&path, csv) {
                Ok(()) => {
                    self.error = None;
                    self.message = Some(tr!("Liste enregistrée : {}", path.display()));
                }
                Err(e) => self.error = Some(e.to_string()),
            }
        }
        dialogs::footer(ui, |ui| {
            if dialogs::primary(ui, tr!("Fermer"), true).clicked()
                || (!overlay
                    && !crate::file_picker::is_open(ui.ctx())
                    && ui.input(|i| i.key_pressed(Key::Escape)))
            {
                *outcome = Outcome::Close;
            }
            let any = report.items.iter().any(|s| self.filter.keeps(s));
            let export =
                egui::Button::new(format!("{}  {}", icon::FILE_CSV, tr!("Exporter la liste…")))
                    .min_size(vec2(100.0, 36.0));
            if ui.add_enabled(any, export).clicked() {
                let dir = crate::settings::shared::export_dir(
                    doc.path.parent().unwrap_or(std::path::Path::new(".")),
                );
                let dialog = rfd::FileDialog::new()
                    .set_title(tr!("Exporter la liste des abonnements"))
                    .set_directory(dir)
                    .set_file_name(tr!("abonnements.csv"))
                    .add_filter("CSV", &["csv"]);
                crate::file_picker::open(ui.ctx(), pick, crate::file_picker::Kind::Save, dialog);
            }
            ui.with_layout(egui::Layout::left_to_right(Align::Center), |ui| {
                let (text, color) = match (&self.error, &self.message) {
                    (Some(e), _) => (format!("{}  {e}", icon::WARNING), pal.negative),
                    (_, Some(m)) => (m.clone(), pal.positive),
                    _ => (
                        report.known_until.map_or(String::new(), |d| {
                            trn!(
                                report.examined,
                                "{0} opération examinée, jusqu'au {1}",
                                "{0} opérations examinées, jusqu'au {1}",
                                date(d)
                            )
                        }),
                        pal.muted,
                    ),
                };
                ui.add(egui::Label::new(RichText::new(text).color(color)).truncate());
            });
        });
    }
}

/// Montant de l'échéance ; « ≈ » s'il varie.
fn amount_text(s: &Subscription) -> String {
    let text = money(s.usual, &s.currency);
    if s.variable {
        format!("≈ {text}")
    } else {
        text
    }
}

/// Filtre la grille sur les opérations de la dépense.
fn show_operations(doc: &mut OpenDoc, s: &Subscription) -> Outcome {
    doc.filters = Filters {
        only: Some(Selection {
            label: s.label.clone(),
            operations: Arc::new(s.operations.iter().copied().collect::<HashSet<u64>>()),
        }),
        ..Filters::default()
    };
    doc.select_account(s.account);
    doc.select_latest_line();
    let here = doc
        .current_account()
        .operations
        .iter()
        .filter(|o| s.operations.contains(&o.uid))
        .count();
    let elsewhere = s.operations.len() - here;
    Outcome::Done(if elsewhere == 0 {
        trn!(here, "{} opération affichée", "{} opérations affichées")
    } else {
        tr!(
            "{} opérations affichées ; {} autres sur un autre compte, avec le même filtre",
            here,
            elsewhere
        )
    })
}

fn facts(s: &Subscription, doc: &OpenDoc) -> Vec<(&'static str, String)> {
    let mut list = vec![
        (
            tr!("Rythme"),
            match s.day {
                Some(31) => tr!("{}, en fin de mois", s.cadence.label()),
                Some(day) => tr!("{}, vers le {}", s.cadence.label(), day),
                None => s.cadence.label().into(),
            },
        ),
        (tr!("Montant"), amount_text(s)),
        (tr!("Par an"), money(s.annual, &s.currency)),
        (tr!("Compte"), doc.document.accounts[s.account].name.clone()),
        (tr!("Première"), date(s.first)),
        (tr!("Dernière"), date(s.last)),
    ];
    if let Some(next) = s.next {
        list.push((tr!("Prochaine"), date(next)));
    }
    list.push((tr!("Déjà payé"), money(s.paid, &s.currency)));
    list
}

/// Ce qui a fait retenir la dépense, et ce qui s'en écarte.
fn reasons(s: &Subscription) -> Vec<String> {
    let e = &s.evidence;
    let mut list = vec![
        tr!("Confiance : {} %", (s.confidence * 100.0).round()),
        tr!(
            "{} échéances, dont {} intervalles réguliers sur {}",
            s.count,
            e.on_time,
            s.count.saturating_sub(1)
        ),
    ];
    if e.known_merchant {
        list.push(tr!("Enseigne ou service connu").into());
    }
    if e.direct_debit {
        list.push(tr!("Payée par prélèvement").into());
    }
    if e.announced {
        list.push(tr!("Le libellé parle d'abonnement ou de cotisation").into());
    }
    if e.missed > 0 {
        list.push(trn!(
            e.missed,
            "{} échéance absente",
            "{} échéances absentes"
        ));
    }
    if s.duplicates > 0 {
        list.push(trn!(
            s.duplicates,
            "{} prélèvement en double, à vérifier",
            "{} prélèvements en double, à vérifier"
        ));
    }
    if s.refunds > 0 {
        list.push(trn!(s.refunds, "{} remboursement", "{} remboursements"));
    }
    for (from, to) in &s.pauses {
        list.push(tr!("Interrompue du {} au {}", date(*from), date(*to)));
    }
    list
}

/// Coût mensuel de chaque dépense, de la plus chère à la moins chère.
fn cost_bars(
    ui: &mut egui::Ui,
    rect: egui::Rect,
    rows: &[(&Subscription, f64)],
    format: &dyn Fn(f64) -> String,
    pal: &Palette,
) {
    const ROW: f32 = 30.0;
    const VALUE: f32 = 130.0;
    let mut rows = rows.to_vec();
    rows.sort_by(|a, b| b.1.total_cmp(&a.1));
    let max = rows.first().map_or(0.0, |r| r.1).max(1e-9);
    let label_width = (rect.width() * 0.26).clamp(150.0, 280.0);
    let mut child = ui.new_child(egui::UiBuilder::new().max_rect(rect));
    egui::ScrollArea::vertical()
        .id_salt("subscriptions_bars")
        .max_height(rect.height())
        .auto_shrink([false, false])
        .show_rows(&mut child, ROW, rows.len(), |ui, range| {
            ui.spacing_mut().item_spacing.y = 0.0;
            for (s, value) in &rows[range] {
                let width = rect.width() - 16.0;
                let (r, response) = ui.allocate_exact_size(vec2(width, ROW), Sense::hover());
                if response.hovered() {
                    ui.painter()
                        .rect_filled(r, 6.0, pal.bg_highlight.gamma_multiply(0.5));
                }
                let (glyph, color) = kind_style(s.kind, pal);
                let label = ui_kit::one_line(
                    ui,
                    format!("{glyph}  {}", s.label),
                    egui::FontId::proportional(13.5),
                    pal.fg,
                    label_width - 12.0,
                );
                let y = r.center().y;
                let left = r.left() + label_width;
                ui.painter().galley(
                    egui::pos2(r.left() + 4.0, y - label.size().y / 2.0),
                    label,
                    pal.fg,
                );
                let full = width - label_width - VALUE;
                let bar = egui::Rect::from_x_y_ranges(
                    left..=left + (full * (value / max) as f32).max(3.0),
                    y - 9.0..=y + 9.0,
                );
                ui.painter()
                    .rect_filled(bar, 5.0, color.gamma_multiply(0.8));
                ui.painter().text(
                    egui::pos2(bar.right() + 8.0, y),
                    egui::Align2::LEFT_CENTER,
                    format(*value),
                    egui::FontId::proportional(12.5),
                    pal.fg_dark,
                );
            }
        });
}

fn empty(ui: &mut egui::Ui, glyph: &str, text: &str, pal: &Palette) {
    ui.add_space(60.0);
    ui.vertical_centered(|ui| {
        ui.label(RichText::new(glyph).size(36.0).color(pal.muted));
        ui.add_space(8.0);
        ui.label(RichText::new(text).color(pal.fg_dark));
    });
}

fn help(ui: &mut egui::Ui, width: f32, height: f32, pal: &Palette) {
    let sections = [
        (
            icon::MAGNIFYING_GLASS,
            tr!("Ce qui est cherché"),
            tr!(
                "Les dépenses qui reviennent à intervalles réguliers, de la semaine à l'année, \
                 même si le libellé change, si le montant varie un peu ou augmente, si une \
                 échéance manque. Les virements entre vos comptes, l'épargne et les retraits sont \
                 laissés de côté, comme les courses et les restaurants."
            ),
        ),
        (
            icon::REPEAT,
            tr!("Abonnements et autres dépenses"),
            tr!(
                "Ce qui se résilie (téléphone, médias, logiciels, sport…) est compté à part des \
                 loyers, crédits, assurances, énergie et impôts. Si une dépense est mal classée, \
                 changez sa nature dans le volet de droite : le choix est gardé dans le fichier."
            ),
        ),
        (
            icon::CALCULATOR,
            tr!("Coûts et hausses"),
            tr!(
                "Tout est ramené au mois : 120 € par an comptent pour 10 €. Un montant qui varie \
                 (≈) compte pour sa moyenne sur un an. Une hausse reste signalée un an. Ce qui est \
                 arrêté ou ignoré n'entre pas dans les totaux ; les autres devises sont converties \
                 avec les cours du convertisseur."
            ),
        ),
        (
            icon::CURSOR_CLICK,
            tr!("Que faire ensuite ?"),
            tr!(
                "Double-cliquez sur une dépense pour ne voir que ses opérations dans la grille. \
                 Ajoutez-la à l'échéancier pour la prévoir. Ignorez-la si elle n'a rien de \
                 régulier : elle reste dans la liste « Ignorés »."
            ),
        ),
    ];
    egui::ScrollArea::vertical()
        .id_salt("subscriptions_help")
        .max_height(height)
        .auto_shrink([false, false])
        .show(ui, |ui| {
            for (glyph, title, text) in sections {
                ui_kit::section(ui, width - 16.0, glyph, title, |ui| {
                    ui.label(RichText::new(text).color(pal.fg_dark));
                });
            }
        });
}

#[cfg(test)]
mod tests {
    use bp_core::i18n::with_lang;
    use bp_core::model::{Mode, Operation, StandardMode};
    use egui_kittest::Harness;
    use egui_kittest::kittest::Queryable;

    use super::*;

    /// Deux ans de deux abonnements, et des achats sans rythme.
    fn doc() -> OpenDoc {
        let mut document = bp_core::manage::new_document("Compte", Amount::ZERO);
        let operations = &mut document.accounts[0].operations;
        operations.clear();
        let today = Date::today();
        let mut push = |day: Date, payee: &str, cents: i64| {
            let uid = operations.len() as u64 + 1;
            operations.push(Operation {
                uid,
                date: day,
                mark_date: day,
                tack: Default::default(),
                mode: Mode::Standard(StandardMode::Prelevement),
                payee: payee.into(),
                details: String::new(),
                category: None,
                amount: Amount::from_cents(-cents),
                extra: Vec::new(),
            });
        };
        for back in (0..24).rev() {
            let day = |shift: i32| {
                let day = Date(today.0 - shift);
                bp_core::scheduler::add_months(day, -back, None).unwrap()
            };
            push(day(5), "PRLV SEPA NETFLIX.COM", 1349);
            push(day(9), "PRLV SEPA SPOTIFY", 1099);
        }
        push(Date(today.0 - 40), "CB QUINCAILLERIE", 2300);
        OpenDoc::new(
            "essai.bp".into(),
            bp_core::file::OpenedFile {
                document,
                format: bp_core::FileFormat::V6,
                protection: None,
                legacy_password: None,
                warnings: Vec::new(),
            },
        )
    }

    struct State {
        form: SubscriptionsForm,
        doc: OpenDoc,
        done: bool,
    }

    fn harness() -> Harness<'static, State> {
        let state = State {
            form: SubscriptionsForm::default(),
            doc: doc(),
            done: false,
        };
        let mut ready = false;
        let mut h = Harness::builder()
            .with_size(vec2(1280.0, 800.0))
            .with_step_dt(0.02)
            .build_ui_state(
                move |ui, state: &mut State| {
                    if !std::mem::replace(&mut ready, true) {
                        crate::theme::install(ui.ctx());
                        return;
                    }
                    if state.done {
                        return;
                    }
                    with_lang(Lang::Fr, || {
                        let outcome = state.form.show(ui.ctx(), &mut state.doc);
                        state.done = !matches!(outcome, Outcome::Keep);
                    });
                },
                state,
            );
        settle(&mut h);
        h
    }

    /// Laisse finir la recherche, puis dessine son résultat.
    fn settle(h: &mut Harness<'_, State>) {
        for _ in 0..500 {
            h.run_steps(2);
            let form = &h.state().form;
            if form.job.is_none() && form.result.is_some() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        h.run_steps(2);
    }

    fn report(h: &Harness<'_, State>) -> Report {
        h.state().form.result.as_ref().unwrap().1.clone()
    }

    #[test]
    fn nothing_is_searched_again_while_nothing_changes() {
        let mut h = harness();
        assert_eq!(report(&h).items.len(), 2);
        for _ in 0..10 {
            h.run_steps(1);
            assert!(h.state().form.job.is_none());
        }
    }

    #[test]
    fn double_click_shows_only_its_transactions() {
        let mut h = harness();
        h.get_by_label("SPOTIFY").click();
        h.get_by_label("SPOTIFY").click();
        h.run_steps(3);
        let state = h.state_mut();
        assert!(state.done);
        state.doc.refresh();
        assert_eq!(state.doc.visible_len(), 24);
        assert!(state.doc.filters.is_active());
    }

    #[test]
    fn adding_to_the_scheduler_asks_first() {
        let schedules = |h: &Harness<'_, State>| {
            bp_core::scheduler::load(&h.state().doc.document)
                .unwrap()
                .schedules
                .len()
        };
        let mut h = harness();
        h.get_by_label_contains("Échéancier…").click();
        h.run_steps(3);
        assert_eq!(schedules(&h), 0);
        h.get_by_label("Ajouter").click();
        h.run_steps(2);
        settle(&mut h);
        assert_eq!(schedules(&h), 1);
        assert!(h.state().doc.dirty);
        assert_eq!(report(&h).items.iter().filter(|s| s.scheduled).count(), 1);
        // Ctrl+Z la retire.
        h.state_mut().doc.undo();
        assert_eq!(schedules(&h), 0);
    }

    #[test]
    fn ignoring_is_kept_in_the_file_and_can_be_undone() {
        let mut h = harness();
        h.get_by_label_contains("Ignorer").click();
        h.run_steps(2);
        settle(&mut h);
        assert_eq!(report(&h).items.iter().filter(|s| s.ignored).count(), 1);
        assert_eq!(Marks::load(&h.state().doc.document).list.len(), 1);
        h.get_by_label_contains("Ignorés ·").click();
        h.run_steps(3);
        h.get_by_label_contains("Rétablir").click();
        h.run_steps(2);
        settle(&mut h);
        assert!(report(&h).items.iter().all(|s| !s.ignored));
        assert!(Marks::load(&h.state().doc.document).list.is_empty());
    }
}
