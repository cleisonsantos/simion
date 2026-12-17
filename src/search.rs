//! Full-text search overlay (Ctrl+K).

use eframe::egui::{
    self, Align2, Color32, Context, FontFamily, FontId, Id, Margin, Modal, Rect, RichText,
    ScrollArea, Sense, TextEdit, Ui, pos2,
    text::{ByteIndex, LayoutJob, LayoutSection, TextFormat},
    vec2,
};

use crate::app::{Action, App};
use crate::icons;
use crate::store::{SearchHit, SearchOptions};
use crate::text::plural;
use crate::theme::{FONT_BODY, FONT_SEMIBOLD, Palette, family};
use crate::ui as widgets;

#[derive(Default)]
pub struct SearchState {
    pub open: bool,
    pub regex: bool,
    pub match_case: bool,
    pub whole_word: bool,
    pub error: Option<String>,
    pub query: String,
    pub results: Vec<SearchHit>,
    pub truncated: bool,
    pub selected: usize,
    pub focus_pending: bool,
    /// Scroll the selected result into view after keyboard navigation.
    pub scroll_selected: bool,
    /// Hit chosen via keyboard or click, drained into an Action by `search_overlay`.
    pub pending_open: Option<SearchHit>,
}

impl App {
    pub fn search_recent(&mut self) {
        self.search.error = None;
        self.search.truncated = false;
        let mut pages = self.pages.clone();
        pages.sort_by_key(|a| std::cmp::Reverse(a.updated_at));
        self.search.results = pages
            .into_iter()
            .take(8)
            .map(|meta| SearchHit {
                page_id: meta.id,
                title: meta.display_title().to_owned(),
                icon: meta.icon,
                snippet: String::new(),
                snippet_match: None,
                block_ord: None,
                match_chars: None,
            })
            .collect();
        self.search.selected = 0;
    }

    pub fn run_search(&mut self) {
        let query = self.search.query.trim().to_owned();
        self.search.error = None;
        if query.is_empty() {
            self.search_recent();
            return;
        }
        let options = SearchOptions {
            regex: self.search.regex,
            match_case: self.search.match_case,
            whole_word: self.search.whole_word,
        };
        let (results, truncated) = match self
            .store
            .as_ref()
            .map(|store| store.search_page(&query, options, 50))
        {
            Some(Ok((results, truncated))) => (results, truncated),
            Some(Err(error)) => {
                self.search.error = Some(error.to_string());
                (Vec::new(), false)
            }
            None => (Vec::new(), false),
        };
        self.search.results = results;
        self.search.truncated = truncated;
        self.search.selected = self
            .search
            .selected
            .min(self.search.results.len().saturating_sub(1));
    }

    pub fn search_keys(&mut self, ctx: &Context) {
        if !self.search.open {
            return;
        }
        let mut changed = false;
        for (key, option) in [(egui::Key::R, 0), (egui::Key::C, 1), (egui::Key::W, 2)] {
            if self.consume_pub(ctx, key, egui::Modifiers::ALT) {
                match option {
                    0 => self.search.regex = !self.search.regex,
                    1 => self.search.match_case = !self.search.match_case,
                    _ => self.search.whole_word = !self.search.whole_word,
                }
                changed = true;
            }
        }
        if changed {
            // Linux may emit text alongside an Alt shortcut. Keep it out of the query.
            ctx.input_mut(|i| i.events.retain(|e| !matches!(e, egui::Event::Text(_))));
            self.persist_search_options();
            self.run_search();
            self.search.selected = 0;
        }
        if self.consume_pub(ctx, egui::Key::Escape, egui::Modifiers::NONE)
            || self.consume_pub(ctx, egui::Key::K, egui::Modifiers::COMMAND)
        {
            self.search.open = false;
            self.search.pending_open = None;
            return;
        }
        let len = self.search.results.len();
        if len == 0 {
            return;
        }
        if self.consume_pub(ctx, egui::Key::ArrowDown, egui::Modifiers::NONE) {
            self.search.selected = (self.search.selected + 1).min(len - 1);
            self.search.scroll_selected = true;
        }
        if self.consume_pub(ctx, egui::Key::ArrowUp, egui::Modifiers::NONE) {
            self.search.selected = self.search.selected.saturating_sub(1);
            self.search.scroll_selected = true;
        }
        if self.consume_pub(ctx, egui::Key::Enter, egui::Modifiers::NONE)
            && let Some(hit) = self.search.results.get(self.search.selected).cloned()
        {
            self.search.pending_open = Some(hit);
        }
    }

    pub fn search_overlay(&mut self, ctx: &Context) -> Vec<Action> {
        let mut actions = Vec::new();
        if !self.search.open {
            return actions;
        }
        if let Some(hit) = self.search.pending_open.take() {
            self.search.open = false;
            actions.push(Action::OpenSearchHit(hit));
            return actions;
        }
        let p = self.palette;
        let width = (ctx.content_rect().width() - 48.0).clamp(320.0, 640.0);
        let results = self.search.results.clone();
        let truncated = self.search.truncated;
        let selected = self.search.selected;
        let scroll_selected = self.search.scroll_selected;
        let focus_pending = self.search.focus_pending;
        let mut query = self.search.query.clone();
        let mut options_changed = false;
        let mut new_selected = selected;

        let modal = Modal::new(Id::unique("simion-search-modal"))
            .backdrop_color(if p.dark {
                Color32::from_black_alpha(150)
            } else {
                Color32::from_black_alpha(40)
            })
            .frame(
                widgets::popup_frame(&p)
                    .inner_margin(Margin::same(10))
                    .corner_radius(14),
            )
            .area(
                Modal::default_area(Id::unique("simion-search-area"))
                    .anchor(Align2::CENTER_TOP, vec2(0.0, 76.0)),
            );

        let response = modal.show(ctx, |ui| {
            ui.set_width(width);
            let input_id = Id::unique("simion-search-input");
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                ui.add_space(2.0);
                let (icon_rect, _) = ui.allocate_exact_size(vec2(18.0, 18.0), Sense::hover());
                icons::search(ui.painter(), icon_rect, p.faint, 1.6);
                let available = (ui.available_width() - 174.0).max(80.0);
                let input = TextEdit::singleline(&mut query)
                    .id(input_id)
                    .frame(egui::Frame::NONE)
                    .margin(Margin::symmetric(2, 8))
                    .font(FontId::new(16.0, family(FONT_BODY)))
                    .text_color(p.text)
                    .desired_width(available)
                    .hint_text(
                        RichText::new("Buscar em todas as páginas…")
                            .size(16.0)
                            .color(p.faint),
                    );
                let output = input.show(ui);
                if focus_pending {
                    output.response.request_focus();
                }
                for (label, enabled, tooltip) in [
                    (
                        ".*",
                        &mut self.search.regex,
                        "Usar expressão regular (Alt+R)",
                    ),
                    (
                        "Aa",
                        &mut self.search.match_case,
                        "Diferenciar maiúsculas e minúsculas (Alt+C)",
                    ),
                    (
                        "ab|",
                        &mut self.search.whole_word,
                        "Buscar palavra inteira (Alt+W)",
                    ),
                ] {
                    let button =
                        egui::Button::new(RichText::new(label).monospace().color(if *enabled {
                            p.accent_text
                        } else {
                            p.muted
                        }))
                        .fill(if *enabled { p.accent_soft } else { p.bg })
                        .stroke(egui::Stroke::new(
                            1.0,
                            if *enabled { p.accent_text } else { p.faint },
                        ))
                        .selected(*enabled);
                    if ui.add(button).on_hover_text(tooltip).clicked() {
                        *enabled = !*enabled;
                        options_changed = true;
                    }
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    widgets::key_hint(ui, "Esc", &p);
                });
            });

            if let Some(error) = &self.search.error {
                ui.colored_label(Color32::from_rgb(220, 65, 65), error);
            }
            ui.add_space(6.0);
            widgets::hairline(ui, &p);
            ui.add_space(4.0);

            if results.is_empty() {
                ui.vertical_centered(|ui| {
                    ui.add_space(20.0);
                    ui.label(
                        RichText::new(if query.trim().is_empty() {
                            "Comece a digitar para buscar"
                        } else {
                            "Nenhum resultado encontrado"
                        })
                        .size(13.0)
                        .color(p.faint),
                    );
                    ui.add_space(20.0);
                });
            } else {
                let list_height = (ctx.content_rect().height() * 0.55).clamp(120.0, 420.0);
                ScrollArea::vertical()
                    .auto_shrink([false, true])
                    .max_height(list_height)
                    .id_salt("simion-search-results")
                    .show(ui, |ui| {
                        ui.spacing_mut().item_spacing.y = 2.0;
                        for (index, hit) in results.iter().enumerate() {
                            let is_selected = index == selected;
                            let (rect, row_response) =
                                result_row(ui, hit, is_selected, &p, width - 20.0);
                            if row_response.clicked() {
                                self.search.pending_open = Some(hit.clone());
                                new_selected = index;
                            }
                            if scroll_selected && is_selected && !ui.is_rect_visible(rect) {
                                ui.scroll_to_rect(rect, None);
                            }
                        }
                    });
            }

            ui.add_space(6.0);
            widgets::hairline(ui, &p);
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                ui.add_space(4.0);
                ui.label(RichText::new("↑ ↓ navegar").size(11.0).color(p.faint));
                ui.label(RichText::new("·").size(11.0).color(p.faint));
                ui.label(RichText::new("Enter abrir").size(11.0).color(p.faint));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let footer = if truncated {
                        format!("primeiros {} de mais — refine a busca", results.len())
                    } else {
                        plural(results.len(), "resultado", "resultados")
                    };
                    ui.label(RichText::new(footer).size(11.0).color(p.faint));
                });
            });
        });

        if response.should_close() {
            self.search.open = false;
            self.search.pending_open = None;
        }

        if options_changed {
            self.persist_search_options();
        }
        if self.search.query != query || options_changed {
            self.search.query = query;
            self.run_search();
            new_selected = 0;
        }
        self.search.selected = new_selected.min(self.search.results.len().saturating_sub(1));
        self.search.focus_pending = false;
        self.search.scroll_selected = false;

        if let Some(hit) = self.search.pending_open.take() {
            self.search.open = false;
            actions.push(Action::OpenSearchHit(hit));
        }

        actions
    }
}

fn result_row(
    ui: &mut Ui,
    hit: &SearchHit,
    selected: bool,
    p: &Palette,
    width: f32,
) -> (Rect, egui::Response) {
    let height = if hit.snippet.is_empty() { 38.0 } else { 54.0 };
    let (rect, response) = ui.allocate_exact_size(vec2(width, height), Sense::click());
    let fill = if selected {
        p.accent_soft
    } else if response.hovered() {
        p.hover
    } else {
        Color32::TRANSPARENT
    };
    if fill != Color32::TRANSPARENT {
        ui.painter().rect_filled(rect, 8, fill);
    }
    if response.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }

    let icon_center = pos2(rect.left() + 20.0, rect.top() + 19.0);
    if hit.icon.trim().is_empty() {
        icons::file(
            ui.painter(),
            Rect::from_center_size(icon_center, vec2(17.0, 17.0)),
            p.muted,
            1.3,
        );
    } else {
        ui.painter().text(
            icon_center,
            Align2::CENTER_CENTER,
            &hit.icon,
            FontId::new(15.0, FontFamily::Proportional),
            p.text,
        );
    }

    let title = hit.title.trim();
    let title = if title.is_empty() {
        "Sem título"
    } else {
        title
    };
    let title_highlight = match (hit.block_ord, hit.match_chars) {
        (None, Some((start, end))) if start < end && !hit.title.trim().is_empty() => {
            let from = crate::markdown::char_to_byte(title, start);
            let to = crate::markdown::char_to_byte(title, end);
            (from < to).then_some((from, to))
        }
        _ => None,
    };
    let title_job = title_highlight_job(title, title_highlight, p);
    let title_galley = ui.fonts_mut(|fonts| fonts.layout_job(title_job));
    let title_clip = ui.painter().with_clip_rect(Rect::from_min_max(
        pos2(rect.left() + 38.0, rect.top()),
        pos2(rect.right() - 8.0, rect.top() + 30.0),
    ));
    title_clip.galley(
        pos2(rect.left() + 38.0, rect.top() + 9.0),
        title_galley,
        p.text,
    );

    if !hit.snippet.is_empty() {
        let job = snippet_job(&hit.snippet, hit.snippet_match, p, width - 46.0);
        let galley = ui.fonts_mut(|fonts| fonts.layout_job(job));
        let clip = ui.painter().with_clip_rect(Rect::from_min_max(
            pos2(rect.left() + 38.0, rect.top() + 26.0),
            pos2(rect.right() - 8.0, rect.bottom() - 2.0),
        ));
        clip.galley(pos2(rect.left() + 38.0, rect.top() + 27.0), galley, p.muted);
    }

    (rect, response)
}

fn snippet_job(
    snippet: &str,
    match_range: Option<(usize, usize)>,
    p: &Palette,
    wrap: f32,
) -> LayoutJob {
    let mut job = LayoutJob {
        text: snippet.to_owned(),
        ..Default::default()
    };
    job.wrap.max_width = wrap;
    job.wrap.max_rows = 2;
    job.break_on_newline = false;

    let normal_format = || TextFormat {
        font_id: FontId::new(12.0, family(FONT_BODY)),
        color: p.muted,
        ..Default::default()
    };
    let match_format = || TextFormat {
        font_id: FontId::new(12.0, family(FONT_SEMIBOLD)),
        color: p.accent_text,
        ..Default::default()
    };

    let highlight = match_range.and_then(|(start, end)| {
        let from = crate::markdown::char_to_byte(snippet, start);
        let to = crate::markdown::char_to_byte(snippet, end);
        (start < end && from < to).then_some((from, to))
    });

    let text_len = snippet.len();
    let mut covered = 0usize;
    if let Some((from, to)) = highlight {
        if from > covered {
            job.sections.push(LayoutSection {
                leading_space: 0.0,
                byte_range: ByteIndex(covered)..ByteIndex(from),
                format: normal_format(),
            });
        }
        job.sections.push(LayoutSection {
            leading_space: 0.0,
            byte_range: ByteIndex(from)..ByteIndex(to),
            format: match_format(),
        });
        covered = to;
    }
    if covered < text_len {
        job.sections.push(LayoutSection {
            leading_space: 0.0,
            byte_range: ByteIndex(covered)..ByteIndex(text_len),
            format: normal_format(),
        });
    }
    job
}

fn title_highlight_job(title: &str, highlight: Option<(usize, usize)>, p: &Palette) -> LayoutJob {
    let mut job = LayoutJob::simple(
        title.to_owned(),
        FontId::new(13.5, family(FONT_SEMIBOLD)),
        p.text,
        f32::INFINITY,
    );
    if let Some((from, to)) = highlight.filter(|(from, to)| from < to) {
        let match_format = TextFormat {
            font_id: FontId::new(13.5, family(FONT_SEMIBOLD)),
            color: p.accent_text,
            ..Default::default()
        };
        job.sections.clear();
        let normal_format = TextFormat {
            font_id: FontId::new(13.5, family(FONT_SEMIBOLD)),
            color: p.text,
            ..Default::default()
        };
        if from > 0 {
            job.sections.push(LayoutSection {
                leading_space: 0.0,
                byte_range: ByteIndex(0)..ByteIndex(from),
                format: normal_format.clone(),
            });
        }
        job.sections.push(LayoutSection {
            leading_space: 0.0,
            byte_range: ByteIndex(from)..ByteIndex(to),
            format: match_format,
        });
        if to < title.len() {
            job.sections.push(LayoutSection {
                leading_space: 0.0,
                byte_range: ByteIndex(to)..ByteIndex(title.len()),
                format: normal_format,
            });
        }
    }
    job
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(app: &mut App, ctx: &Context, events: Vec<egui::Event>) -> Vec<Action> {
        let mut actions = Vec::new();
        let mut output = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(1000.0, 700.0))),
                events,
                ..Default::default()
            },
            |ui| {
                app.search_keys(ui.ctx());
                actions = app.search_overlay(ui.ctx());
            },
        );
        output.textures_delta.clear();
        actions
    }

    #[test]
    fn enter_emits_open_search_hit_for_selected_result() {
        let ctx = Context::default();
        crate::theme::install_fonts(&ctx);
        let mut app = App::blank();
        let first = SearchHit {
            page_id: 1,
            title: "Primeira".into(),
            icon: String::new(),
            snippet: String::new(),
            snippet_match: None,
            block_ord: None,
            match_chars: Some((0, 4)),
        };
        let second = SearchHit {
            page_id: 2,
            title: "Segunda".into(),
            icon: String::new(),
            snippet: "Uma citação".into(),
            snippet_match: Some((4, 11)),
            block_ord: Some(3),
            match_chars: Some((4, 11)),
        };
        app.search.open = true;
        app.search.results = vec![first, second.clone()];
        app.search.selected = 1;

        let actions = frame(
            &mut app,
            &ctx,
            vec![egui::Event::Key {
                key: egui::Key::Enter,
                physical_key: Some(egui::Key::Enter),
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            }],
        );
        assert!(!app.search.open);
        assert!(app.search.pending_open.is_none());
        assert_eq!(actions.len(), 1);
        match &actions[0] {
            Action::OpenSearchHit(hit) => assert_eq!(hit, &second),
            other => panic!("esperava Action::OpenSearchHit, veio {other:?}"),
        }
    }

    #[test]
    fn snippet_job_highlights_only_the_received_range() {
        let p = crate::theme::palette(crate::theme::Mode::Light);
        let snippet = "a casa e a Casa grande";
        let job = snippet_job(snippet, Some((11, 15)), &p, 400.0);
        let highlighted: Vec<_> = job
            .sections
            .iter()
            .filter(|section| section.format.color == p.accent_text)
            .collect();
        assert_eq!(highlighted.len(), 1);
        assert_eq!(highlighted[0].byte_range.start.0, 11);
        assert_eq!(highlighted[0].byte_range.end.0, 15);
        assert_eq!(
            &snippet[highlighted[0].byte_range.start.0..highlighted[0].byte_range.end.0],
            "Casa"
        );
        assert_eq!(highlighted[0].format.font_id.family, family(FONT_SEMIBOLD));

        let job = snippet_job(snippet, None, &p, 400.0);
        assert!(
            job.sections
                .iter()
                .all(|section| section.format.color != p.accent_text)
        );
    }

    #[test]
    fn title_highlight_job_highlights_only_the_received_range() {
        let p = crate::theme::palette(crate::theme::Mode::Light);
        let title = "Titulo Unico";
        let job = title_highlight_job(title, Some((0, 6)), &p);
        let highlighted: Vec<_> = job
            .sections
            .iter()
            .filter(|section| section.format.color == p.accent_text)
            .collect();
        assert_eq!(highlighted.len(), 1);
        assert_eq!(
            &title[highlighted[0].byte_range.start.0..highlighted[0].byte_range.end.0],
            "Titulo"
        );

        let job = title_highlight_job(title, None, &p);
        assert!(
            job.sections
                .iter()
                .all(|section| section.format.color != p.accent_text)
        );
    }

    #[test]
    fn alt_toggles_persist_search_options_in_store() {
        let mut path = std::env::temp_dir();
        path.push(format!(
            "simion-search-opts-{}-{}.db",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let store = crate::store::Store::open(&path).unwrap();
        let ctx = Context::default();
        crate::theme::install_fonts(&ctx);
        let mut app = App::blank();
        app.store = Some(store);
        app.search.open = true;

        let press_alt = |app: &mut App, key: egui::Key| {
            frame(
                app,
                &ctx,
                vec![egui::Event::Key {
                    key,
                    physical_key: Some(key),
                    pressed: true,
                    repeat: false,
                    modifiers: egui::Modifiers::ALT,
                }],
            );
        };

        press_alt(&mut app, egui::Key::R);
        {
            let store = app.store.as_ref().unwrap();
            assert_eq!(store.setting("search_regex").unwrap().as_deref(), Some("1"));
            assert_eq!(
                store.setting("search_match_case").unwrap().as_deref(),
                Some("0")
            );
            assert_eq!(
                store.setting("search_whole_word").unwrap().as_deref(),
                Some("0")
            );
        }

        press_alt(&mut app, egui::Key::C);
        press_alt(&mut app, egui::Key::W);
        {
            let store = app.store.as_ref().unwrap();
            assert_eq!(store.setting("search_regex").unwrap().as_deref(), Some("1"));
            assert_eq!(
                store.setting("search_match_case").unwrap().as_deref(),
                Some("1")
            );
            assert_eq!(
                store.setting("search_whole_word").unwrap().as_deref(),
                Some("1")
            );
        }

        press_alt(&mut app, egui::Key::R);
        assert_eq!(
            app.store
                .as_ref()
                .unwrap()
                .setting("search_regex")
                .unwrap()
                .as_deref(),
            Some("0")
        );

        drop(app);
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn alt_toggles_preserve_query_and_allow_typing_next_frame() {
        for (key, text) in [
            (egui::Key::R, "r"),
            (egui::Key::C, "c"),
            (egui::Key::W, "w"),
        ] {
            for with_text in [false, true] {
                let ctx = Context::default();
                crate::theme::install_fonts(&ctx);
                let mut app = App::blank();
                app.search.open = true;
                app.search.focus_pending = true;
                frame(&mut app, &ctx, vec![]);
                frame(&mut app, &ctx, vec![egui::Event::Text("alpha".into())]);
                assert_eq!(app.search.query, "alpha");

                for enabled in [true, false] {
                    let mut events = vec![egui::Event::Key {
                        key,
                        physical_key: Some(key),
                        pressed: true,
                        repeat: false,
                        modifiers: egui::Modifiers::ALT,
                    }];
                    if with_text {
                        events.push(egui::Event::Text(text.into()));
                    }
                    frame(&mut app, &ctx, events);
                    assert_eq!(app.search.query, "alpha");
                    assert_eq!(app.search.regex, enabled && key == egui::Key::R);
                    assert_eq!(app.search.match_case, enabled && key == egui::Key::C);
                    assert_eq!(app.search.whole_word, enabled && key == egui::Key::W);
                }

                frame(&mut app, &ctx, vec![egui::Event::Text(" beta".into())]);
                assert_eq!(app.search.query, "alpha beta");
            }
        }
    }
}
