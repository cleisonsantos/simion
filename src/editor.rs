//! The block editor: title, blocks, inline formatting and the gutter handles.

use std::ops::Range;
use std::sync::Arc;
use std::time::Duration;

use eframe::egui::{
    self, Align, Align2, Color32, CursorIcon, FontFamily, FontId, Frame, Id, Key, Label, Layout,
    Margin, Modifiers, Rect, RichText, Sense, Shape, Stroke, TextEdit, Ui, Vec2, pos2,
    text::{ByteIndex, CCursor, CCursorRange, CharIndex, LayoutJob, LayoutSection, TextFormat},
    text_edit::{TextBuffer, TextEditState},
    vec2,
};

use crate::app::{Action, App, Focus, PendingFocus};
use crate::icons;
use crate::images;
use crate::markdown::{self, InlineLayout};
use crate::model::BlockKind;
use crate::spell::Spell;
use crate::store::unix_now;
use crate::syntax;
use crate::text::{format_edit_date, plural, show_absolute_edit_date};
use crate::theme::{
    FONT_BODY, FONT_ITALIC, FONT_MEDIUM, FONT_MONO, FONT_SEMIBOLD, FONT_SEMIBOLD_ITALIC, GUTTER,
    INDENT_WIDTH, MAX_CONTENT_WIDTH, Palette, family, mix_color,
};
use crate::ui as widgets;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TextSpan {
    pub anchor: (usize, usize),
    pub head: (usize, usize),
}

impl TextSpan {
    fn ordered(self) -> ((usize, usize), (usize, usize)) {
        (self.anchor.min(self.head), self.anchor.max(self.head))
    }
}

#[derive(Clone, Copy, Debug)]
pub enum BlockContextAction {
    Cut,
    Copy,
    Paste,
    Duplicate,
    Delete,
    Transform(BlockKind),
    Move(i32),
}

#[derive(Clone, Default)]
struct FormatBarState {
    selection: Vec<(u64, usize, usize)>,
    dismissed: bool,
    rect: Option<Rect>,
    buttons: Vec<Rect>,
    /// Block-kind popup rect, so its clicks count as bar clicks.
    menu: Option<Rect>,
    // Keep the drawn position when formatting moves the selected label past markers.
    anchor: Option<egui::Pos2>,
}

fn format_bar_id() -> Id {
    Id::unique("floating-format-bar")
}

fn format_menu_id() -> Id {
    format_bar_id().with("block-kind-menu")
}

impl App {
    fn format_selection(&self, ctx: &egui::Context) -> Vec<(u64, usize, usize)> {
        let range = if let Some(span) = self.text_span.filter(|s| s.anchor != s.head) {
            Some(span.ordered())
        } else {
            self.block_selection_range()
                .map(|(lo, hi)| ((lo, 0), (hi, self.page.blocks[hi].text.chars().count())))
        };
        if let Some(((lo, a), (hi, b))) = range {
            return (lo..=hi)
                .filter_map(|index| {
                    let block = self.page.blocks.get(index)?;
                    let start = if index == lo { a } else { 0 };
                    let end = if index == hi {
                        b
                    } else {
                        block.text.chars().count()
                    };
                    (block.kind.accepts_text() && start < end).then_some((block.id, start, end))
                })
                .collect();
        }
        if let Focus::Block(id) = self.focus
            && let Some(index) = self.index_of(id)
            && self.page.blocks[index].kind.accepts_text()
            && let Some((a, b)) = self.cursor_range_for(ctx, id)
            && a != b
        {
            return vec![(id, a.min(b), a.max(b))];
        }
        Vec::new()
    }

    fn format_bar_pointer(ctx: &egui::Context) -> bool {
        [false, true].into_iter().any(|fixed| {
            let id = if fixed {
                format_bar_id().with("fixed")
            } else {
                format_bar_id()
            };
            let menu_id = if fixed {
                format_menu_id().with("fixed")
            } else {
                format_menu_id()
            };
            let Some(state) = ctx.data(|d| d.get_temp::<FormatBarState>(id)) else {
                return false;
            };
            let menu = state.menu.filter(|_| egui::Popup::is_id_open(ctx, menu_id));
            ctx.input(|i| {
                i.pointer.interact_pos().is_some_and(|p| {
                    state.rect.is_some_and(|r| r.contains(p)) || menu.is_some_and(|r| r.contains(p))
                })
            })
        })
    }

    /// Kind shared by every block the bar acts on, if they all agree.
    fn format_bar_common_kind(&self, ctx: &egui::Context) -> Option<BlockKind> {
        let indices: Vec<usize> = if let Some((lo, hi)) = self.block_selection_range() {
            (lo..=hi).collect()
        } else {
            self.format_selection(ctx)
                .iter()
                .filter_map(|(id, _, _)| self.index_of(*id))
                .collect()
        };
        let kind = self.page.blocks.get(*indices.first()?)?.kind;
        indices
            .iter()
            .all(|&i| self.page.blocks[i].kind == kind)
            .then_some(kind)
    }

    /// Transforms every block touched by the bar's selection, keeping the
    /// text selection (span or native caret) in place.
    fn transform_format_selection(&mut self, ctx: &egui::Context, kind: BlockKind) {
        if self.block_selection_range().is_some() {
            self.transform_selection(kind);
        } else {
            let selection = self.format_selection(ctx);
            let indices: Vec<usize> = selection
                .iter()
                .filter_map(|(id, _, _)| self.index_of(*id))
                .collect();
            let (Some(&lo), Some(&hi)) = (indices.iter().min(), indices.iter().max()) else {
                return;
            };
            let native = match (self.text_span, self.focus) {
                (None, Focus::Block(id)) => TextEditState::load(ctx, block_te_id(id))
                    .and_then(|s| s.cursor.char_range())
                    .map(|r| (id, (r.secondary.index.0, r.primary.index.0))),
                _ => None,
            };
            if !self.transform_range(lo, hi, kind) {
                return;
            }
            if !kind.accepts_text() {
                // Divider clears the text, so offsets no longer exist: select the blocks.
                self.text_span = None;
                self.text_anchor = None;
                self.focus = Focus::None;
                self.block_selection = Some((self.page.blocks[lo].id, self.page.blocks[hi].id));
            } else if let Some((id, range)) = native {
                self.focus = Focus::Block(id);
                self.pending = Some(PendingFocus {
                    target: Focus::Block(id),
                    range: Some(range),
                    select_all: false,
                });
            }
        }
        let selection = self.format_selection(ctx);
        ctx.data_mut(|d| {
            let mut state = d
                .get_temp::<FormatBarState>(format_bar_id())
                .unwrap_or_default();
            state.selection = selection;
            d.insert_temp(format_bar_id(), state);
        });
        ctx.request_repaint();
    }

    /// Process dismissal before the editor can collapse a selection on Escape.
    fn format_bar_input(&mut self, ctx: &egui::Context) -> bool {
        let fixed_menu = format_menu_id().with("fixed");
        if egui::Popup::is_id_open(ctx, fixed_menu)
            && self.consume_pub(ctx, Key::Escape, Modifiers::NONE)
        {
            egui::Popup::close_id(ctx, fixed_menu);
            return true;
        }
        let selection = self.format_selection(ctx);
        let mut state = ctx
            .data(|d| d.get_temp::<FormatBarState>(format_bar_id()))
            .unwrap_or_default();
        if state.selection != selection {
            state.dismissed = false;
            state.anchor = None;
            state.selection = selection.clone();
        }
        if selection.is_empty() {
            state.rect = None;
        } else if egui::Popup::is_id_open(ctx, format_menu_id())
            && self.consume_pub(ctx, Key::Escape, Modifiers::NONE)
        {
            // First Escape only closes the block-kind menu.
            egui::Popup::close_id(ctx, format_menu_id());
            ctx.data_mut(|d| d.insert_temp(format_bar_id(), state));
            return true;
        } else if state.rect.is_some()
            && !state.dismissed
            && self.consume_pub(ctx, Key::Escape, Modifiers::NONE)
        {
            state.dismissed = true;
            state.rect = None;
            ctx.data_mut(|d| d.insert_temp(format_bar_id(), state));
            return true;
        } else if ctx.input(|i| {
            i.events
                .iter()
                .any(|e| matches!(e, egui::Event::Text(_) | egui::Event::Paste(_)))
        }) || ctx.input(|i| i.pointer.any_pressed()) && !Self::format_bar_pointer(ctx)
        {
            state.dismissed = true;
            state.rect = None;
        }
        ctx.data_mut(|d| d.insert_temp(format_bar_id(), state));
        Self::format_bar_pointer(ctx)
            && ctx.input(|i| i.pointer.any_down() || i.pointer.any_released())
    }

    fn apply_format_bar(&mut self, ctx: &egui::Context, action: usize) {
        let selection = self.format_selection(ctx);
        let pending = self.pending.take();
        let mut span = self.text_span;
        for (id, a, b) in selection {
            if action == 4 {
                self.insert_link(id, (a, b));
            } else {
                self.inline_toggle(INLINE_FORMAT_MARKERS[action], id, (a, b));
            }
            if let Some(range) = self.pending.take().and_then(|p| p.range) {
                // Keep the label selected; insert_link normally selects its URL for keyboard editing.
                let range = if action == 4 { (a + 1, b + 1) } else { range };
                if let Some(index) = self.index_of(id) {
                    if let Some(ref mut span) = span {
                        let forward = span.anchor <= span.head;
                        for (point, start) in
                            [(&mut span.anchor, forward), (&mut span.head, !forward)]
                        {
                            if point.0 == index {
                                point.1 = if start { range.0 } else { range.1 };
                            }
                        }
                    } else if self.block_selection.is_none() {
                        let mut state =
                            TextEditState::load(ctx, block_te_id(id)).unwrap_or_default();
                        let reverse = state
                            .cursor
                            .char_range()
                            .is_some_and(|r| r.primary.index.0 < r.secondary.index.0);
                        let (anchor, head) = if reverse { (range.1, range.0) } else { range };
                        state.cursor.set_char_range(Some(CCursorRange::two(
                            CCursor::new(anchor),
                            CCursor::new(head),
                        )));
                        state.store(ctx, block_te_id(id));
                        self.cursors.insert(id, range);
                    }
                }
            }
        }
        self.text_span = span;
        self.pending = pending;
        let selection = self.format_selection(ctx);
        ctx.data_mut(|d| {
            let mut state = d
                .get_temp::<FormatBarState>(format_bar_id())
                .unwrap_or_default();
            state.selection = selection;
            state.anchor = state.rect.map(|rect| rect.min);
            d.insert_temp(format_bar_id(), state);
        });
        ctx.request_repaint();
    }

    /// Shared controls and active styles for both toolbar placements.
    fn format_controls(
        &self,
        ui: &mut Ui,
        state: &mut FormatBarState,
        menu_id: Id,
    ) -> (Option<usize>, Option<BlockKind>) {
        let ctx = ui.ctx().clone();
        let selection = self.format_selection(&ctx);
        let enabled = !selection.is_empty();
        let active: Vec<bool> = (0..5)
            .map(|action| {
                !selection.is_empty()
                    && selection.iter().all(|(id, a, b)| {
                        let text = &self.page.blocks[self.index_of(*id).unwrap()].text;
                        let start = markdown::char_to_byte(text, *a);
                        let end = markdown::char_to_byte(text, *b);
                        let parsed = markdown::parse_inline(text);
                        // Ignore hidden delimiters, but require every selected content piece to carry the style.
                        let pieces: Vec<_> = parsed
                            .pieces
                            .iter()
                            .filter(|p| !p.marker && p.range.start < end && p.range.end > start)
                            .collect();
                        !pieces.is_empty()
                            && pieces.iter().all(|p| {
                                parsed.styles.iter().any(|(r, s)| {
                                    r.start <= p.range.start.max(start)
                                        && r.end >= p.range.end.min(end)
                                        && [s.bold, s.italic, s.strike, s.code, s.link][action]
                                })
                            })
                    })
            })
            .collect();

        let common = self.format_bar_common_kind(&ctx);
        let p = self.palette;
        let mut clicked = None;
        let mut picked = None;
        ui.spacing_mut().item_spacing.x = 4.0;
        ui.spacing_mut().interact_size.y = 26.0;
        ui.horizontal(|ui| {
            for (action, (label, tip)) in [
                ("B", "Negrito (Ctrl B)"),
                ("I", "Itálico (Ctrl I)"),
                ("S", "Riscado (Ctrl ⇧ S)"),
                ("</>", "Código inline (Ctrl E)"),
                ("", "Link (Ctrl ⇧ K)"),
            ]
            .into_iter()
            .enumerate()
            {
                let response = ui.add_enabled(enabled, |ui: &mut Ui| {
                    ui.allocate_exact_size(vec2(26.0, 26.0), Sense::CLICK).1
                });
                let rect = response.rect;
                state.buttons.push(rect);
                if active[action] || response.hovered() {
                    ui.painter().rect_filled(
                        rect,
                        4,
                        if active[action] {
                            p.accent_soft
                        } else {
                            p.hover
                        },
                    );
                }
                let color = if !enabled {
                    p.faint
                } else if active[action] {
                    p.accent
                } else {
                    p.text
                };
                if action == 4 {
                    // Two interlocking links, drawn with the app's vector palette.
                    for delta in [-3.0, 3.0] {
                        ui.painter().rect_stroke(
                            Rect::from_center_size(
                                rect.center() + vec2(delta, -delta),
                                vec2(10.0, 7.0),
                            ),
                            3,
                            Stroke::new(1.3, color),
                            egui::StrokeKind::Inside,
                        );
                    }
                    ui.painter().line_segment(
                        [
                            rect.center() - vec2(3.0, -3.0),
                            rect.center() + vec2(3.0, -3.0),
                        ],
                        Stroke::new(1.3, color),
                    );
                } else {
                    ui.painter().text(
                        rect.center(),
                        Align2::CENTER_CENTER,
                        label,
                        FontId::proportional(14.0),
                        color,
                    );
                }
                if response.clicked() {
                    clicked = Some(action);
                }
                response.on_hover_text(tip);
            }
            let response = ui.add_enabled(enabled, |ui: &mut Ui| {
                ui.allocate_exact_size(vec2(26.0, 26.0), Sense::CLICK).1
            });
            let rect = response.rect;
            state.buttons.push(rect);
            let open = egui::Popup::is_id_open(&ctx, menu_id);
            if open || response.hovered() {
                ui.painter()
                    .rect_filled(rect, 4, if open { p.accent_soft } else { p.hover });
            }
            let color = if !enabled {
                p.faint
            } else if open {
                p.accent
            } else {
                p.text
            };
            ui.painter().text(
                rect.center() - vec2(3.0, 0.0),
                Align2::CENTER_CENTER,
                "T",
                FontId::proportional(14.0),
                color,
            );
            // Drawn caret: the bundled fonts may lack "▾".
            let c = rect.center() + vec2(6.0, 1.0);
            ui.painter().add(egui::Shape::convex_polygon(
                vec![
                    c + vec2(-3.0, -1.5),
                    c + vec2(3.0, -1.5),
                    c + vec2(0.0, 2.0),
                ],
                color,
                Stroke::NONE,
            ));
            let menu = egui::Popup::menu(&response)
                .id(menu_id)
                .width(220.0)
                .show(|ui| {
                    ui.set_width(220.0);
                    let mut chosen = None;
                    for kind in BlockKind::ALL {
                        let selected = common == Some(kind);
                        if widgets::menu_row(
                            ui,
                            &format!("{}{}", if selected { "● " } else { "" }, kind.label()),
                            None,
                            false,
                            selected,
                            &p,
                        )
                        .clicked()
                        {
                            chosen = Some(kind);
                        }
                    }
                    chosen
                });
            if let Some(menu) = menu {
                state.menu = Some(menu.response.rect);
                picked = menu.inner;
            }
            response.on_hover_text("Transformar em (tipo de bloco)");
        });
        (clicked, picked)
    }

    fn dispatch_format_controls(
        &mut self,
        ctx: &egui::Context,
        menu_id: Id,
        (clicked, picked): (Option<usize>, Option<BlockKind>),
    ) {
        if let Some(action) = clicked {
            self.apply_format_bar(ctx, action);
        }
        if let Some(kind) = picked {
            egui::Popup::close_id(ctx, menu_id);
            self.transform_format_selection(ctx, kind);
        }
    }

    fn fixed_format_bar(&mut self, ui: &mut Ui) {
        let id = format_bar_id().with("fixed");
        let mut state = FormatBarState::default();
        let mut clicked = (None, None);
        if self.format_bar_visible {
            let p = self.palette;
            let output = Frame::new()
                .fill(p.elevated)
                .inner_margin(4)
                .show(ui, |ui| {
                    ui.set_min_width(ui.available_width());
                    clicked = self.format_controls(ui, &mut state, format_menu_id().with("fixed"));
                });
            state.rect = Some(output.response.rect);
            widgets::hairline(ui, &p);
        } else {
            egui::Popup::close_id(ui.ctx(), format_menu_id().with("fixed"));
        }
        ui.ctx().data_mut(|d| d.insert_temp(id, state));
        self.dispatch_format_controls(ui.ctx(), format_menu_id().with("fixed"), clicked);
    }

    /// Foreground area emitted after all editor text and selection painting.
    fn format_bar(&mut self, ctx: &egui::Context, viewport: Rect) {
        let selection = self.format_selection(ctx);
        let mut state = ctx
            .data(|d| d.get_temp::<FormatBarState>(format_bar_id()))
            .unwrap_or_default();
        if state.selection != selection {
            state.dismissed = false;
            state.anchor = None;
            state.selection = selection.clone();
        }
        state.rect = None;
        state.menu = None;
        state.buttons.clear();
        if !selection.is_empty() && !state.dismissed {
            let (id, start, _) = selection[0];
            if let Some((galley, origin)) = self.block_galleys.get(&id)
                && let Some(block_rect) = self.block_rects.get(&id)
            {
                let line = galley
                    .pos_from_cursor(CCursor::new(start))
                    .translate(origin.to_vec2());
                if line.intersects(viewport) && block_rect.intersects(viewport) {
                    let bounds = ctx.content_rect().shrink(4.0);
                    let size = vec2(188.0, 40.0);
                    let y = if line.top() - size.y - 6.0 >= bounds.top() {
                        line.top() - size.y - 6.0
                    } else {
                        let (last_id, _, end) = *selection.last().unwrap();
                        self.block_galleys
                            .get(&last_id)
                            .map_or(line.bottom(), |(g, origin)| {
                                g.pos_from_cursor(CCursor::new(end)).bottom() + origin.y
                            })
                            + 6.0
                    };
                    // If neither side has room, do not cover selected text.
                    if y + size.y > bounds.bottom() {
                        egui::Popup::close_id(ctx, format_menu_id());
                        ctx.data_mut(|d| d.insert_temp(format_bar_id(), state));
                        return;
                    }
                    let anchor = state.anchor.unwrap_or(pos2(line.left(), y));
                    let pos = pos2(
                        anchor
                            .x
                            .clamp(bounds.left(), (bounds.right() - size.x).max(bounds.left())),
                        anchor
                            .y
                            .clamp(bounds.top(), (bounds.bottom() - size.y).max(bounds.top())),
                    );
                    let p = self.palette;
                    let mut clicked = (None, None);
                    let output = egui::Area::new(format_bar_id())
                        .order(egui::Order::Foreground)
                        .movable(false)
                        .sense(Sense::CLICK)
                        .fixed_pos(pos)
                        .show(ctx, |ui| {
                            Frame::new()
                                .fill(p.elevated)
                                .stroke(Stroke::new(1.0, p.border))
                                .corner_radius(7)
                                .inner_margin(4)
                                .shadow(egui::epaint::Shadow {
                                    offset: [0, 2],
                                    blur: 8,
                                    spread: 0,
                                    color: p.shadow,
                                })
                                .show(ui, |ui| {
                                    clicked =
                                        self.format_controls(ui, &mut state, format_menu_id());
                                });
                        });
                    state.rect = Some(output.response.rect);
                    ctx.data_mut(|d| d.insert_temp(format_bar_id(), state.clone()));
                    if clicked.0.is_some() || clicked.1.is_some() {
                        self.dispatch_format_controls(ctx, format_menu_id(), clicked);
                        return;
                    }
                }
            }
        }
        if state.rect.is_none() {
            egui::Popup::close_id(ctx, format_menu_id());
        }
        ctx.data_mut(|d| d.insert_temp(format_bar_id(), state));
    }
}

impl App {
    pub fn editor(&mut self, ui: &mut Ui, actions: &mut Vec<Action>) {
        // egui otherwise surrenders TextEdit focus on any click elsewhere,
        // even when the clicked control itself is not focusable.
        let surrender_focus_on = ui.ctx().options(|o| o.input_options.surrender_focus_on);
        if Self::format_bar_pointer(ui.ctx()) {
            ui.ctx().options_mut(|o| {
                o.input_options.surrender_focus_on = egui::SurrenderFocusOn::Never
            });
        }
        let p = self.palette;
        let mut reset_scroll = false;
        if self.reset_scroll {
            self.reset_scroll = false;
            reset_scroll = true;
        }

        // Restore native focus before any other field can report its old focus.
        // The target TextEdit may only be created later in this frame.
        if let Some(pending) = &self.pending {
            let id = match pending.target {
                Focus::Block(id) => Some(block_te_id(id)),
                Focus::Title => Some(title_te_id(self.current.unwrap_or(0))),
                Focus::None => None,
            };
            if let Some(id) = id {
                ui.memory_mut(|memory| memory.request_focus(id));
            }
        }
        self.header(ui, actions);
        widgets::hairline(ui, &p);

        self.fixed_format_bar(ui);

        let page_id = self.current.unwrap_or(0);
        let mut scroll = egui::ScrollArea::vertical()
            // Caret navigation must use the final viewport in the same frame.
            .animated(false)
            .auto_shrink([false, false])
            .id_salt(("simion-editor", page_id));
        if reset_scroll {
            scroll = scroll.vertical_scroll_offset(0.0);
        }
        if let Some(offset) = self.page_scroll_restore.take()
            && offset.is_finite()
        {
            scroll = scroll.vertical_scroll_offset(offset.max(0.0));
        }

        let paging = if !self.search.open && self.slash.is_none() && self.code_lang_menu.is_none() {
            if self.consume_pub(ui.ctx(), Key::PageDown, Modifiers::NONE) {
                Some(true)
            } else if self.consume_pub(ui.ctx(), Key::PageUp, Modifiers::NONE) {
                Some(false)
            } else {
                None
            }
        } else {
            None
        };
        let paging_id = ui.scope_id().with(("editor-paging", page_id));
        if let Some(down) = paging {
            if let Some((offset, height, maximum)) = ui
                .ctx()
                .data(|data| data.get_temp::<(f32, f32, f32)>(paging_id))
            {
                let target =
                    (offset + if down { height * 0.8 } else { -height * 0.8 }).clamp(0.0, maximum);
                scroll = scroll.vertical_scroll_offset(target);
            }
            self.scroll_to = None;
        }
        let output = scroll.show_viewport(ui, |ui, viewport| {
            self.editor_content(ui, viewport, actions);
        });
        let scroll_offset = output.state.clamped_offset().y;
        if scroll_offset.is_finite() {
            self.editor_scroll_offset = scroll_offset.max(0.0);
        }
        ui.ctx()
            .data_mut(|data| data.insert_temp(editor_viewport_id(), output.inner_rect));
        ui.ctx().data_mut(|data| {
            data.insert_temp(
                paging_id,
                (
                    output.state.clamped_offset().y,
                    output.inner_rect.height(),
                    (output.content_size.y - output.inner_rect.height()).max(0.0),
                ),
            )
        });
        if let Some(down) = paging {
            let visible: Vec<_> = self
                .page
                .blocks
                .iter()
                .filter(|block| {
                    block.kind.accepts_text()
                        && self
                            .block_rects
                            .get(&block.id)
                            .is_some_and(|rect| rect.intersects(output.inner_rect))
                })
                .collect();
            let nonempty: Vec<_> = visible
                .iter()
                .copied()
                .filter(|block| !block.text.is_empty())
                .collect();
            let candidates = if nonempty.is_empty() {
                &visible
            } else {
                &nonempty
            };
            if let Some(block) = if down {
                candidates.last()
            } else {
                candidates.first()
            } {
                let id = block.id;
                let caret = self.block_galleys.get(&id).map_or(0, |(galley, origin)| {
                    let rect = self.block_rects[&id].intersect(output.inner_rect);
                    let y = if down {
                        rect.bottom() - 2.0
                    } else {
                        rect.top() + 2.0
                    };
                    galley.cursor_from_pos(pos2(origin.x, y) - *origin).index.0
                });
                self.block_selection = None;
                self.text_span = None;
                self.focus_block(id, caret);
                self.scroll_to = None;
                ui.ctx().request_repaint();
            }
        }
        self.format_bar(ui.ctx(), output.inner_rect);
        ui.ctx()
            .options_mut(|o| o.input_options.surrender_focus_on = surrender_focus_on);
    }

    fn editor_content(&mut self, ui: &mut Ui, viewport: Rect, actions: &mut Vec<Action>) {
        let full_width = ui.available_width();
        let inner_width = (full_width - 64.0).clamp(280.0, MAX_CONTENT_WIDTH);
        let left = ((full_width - inner_width) / 2.0).max(22.0);
        let editor_left = ui.cursor().left();

        ui.horizontal_top(|ui| {
            ui.spacing_mut().item_spacing.x = 0.0;
            ui.add_space(left);
            ui.vertical(|ui| {
                ui.set_width(inner_width);
                ui.add_space(22.0 * self.zoom);
                self.page_icon(ui, actions);
                self.page_title(ui, actions);
                ui.add_space(6.0);
                self.blocks(ui, viewport, editor_left, actions);
            });
        });
    }

    fn header(&mut self, ui: &mut Ui, actions: &mut Vec<Action>) {
        let p = self.palette;
        let zoom = self.zoom;
        let page_id = self.current;
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            ui.add_space(6.0);
            ui.spacing_mut().item_spacing.x = 2.0;
            if !self.sidebar_visible {
                let resp = widgets::icon_button(
                    ui,
                    26.0,
                    p.muted,
                    "Mostrar barra lateral  Ctrl+\\",
                    |painter, rect, color| {
                        icons::panel_left(painter, rect, color, 1.5);
                    },
                );
                if resp.clicked() {
                    actions.push(Action::ToggleSidebar);
                }
                ui.add_space(4.0);
            }

            if let Some(current) = page_id {
                let path = self.path_to(current);
                let start = path.len().saturating_sub(3);
                if start > 0 {
                    ui.label(RichText::new("…").size(12.0).color(p.faint));
                    ui.label(RichText::new("/").size(12.0).color(p.faint));
                }
                for (position, id) in path.iter().enumerate().skip(start) {
                    let Some(meta) = self.meta_of(*id).cloned() else {
                        continue;
                    };
                    let last = *id == current;
                    let label = meta.display_title();
                    let text = if last {
                        RichText::new(label)
                            .size(12.5)
                            .color(p.muted)
                            .font(FontId::new(12.5, family(FONT_MEDIUM)))
                    } else {
                        RichText::new(label).size(12.5).color(p.faint)
                    };
                    let resp = ui.add(Label::new(text).selectable(false).sense(Sense::click()));
                    if resp.hovered() {
                        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
                    }
                    if resp.clicked() && !last {
                        actions.push(Action::SelectPage(*id));
                    }
                    if position + 1 < path.len() {
                        ui.label(RichText::new("/").size(12.0).color(p.faint));
                    }
                }
            }

            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = 2.0;
                if let Some(current) = page_id {
                    let more = widgets::icon_button(
                        ui,
                        28.0,
                        p.muted,
                        "Mais opções",
                        |painter, rect, color| {
                            icons::dots_h(painter, rect, color);
                        },
                    );
                    if more.clicked() {
                        actions.push(Action::OpenPageMenu(current, more.rect.left_bottom()));
                    }

                    let export = widgets::icon_button(
                        ui,
                        28.0,
                        p.muted,
                        "Exportar como Markdown",
                        |painter, rect, color| {
                            icons::download(painter, rect, color, 1.5);
                        },
                    );
                    if export.clicked() {
                        actions.push(Action::ExportMarkdown(current));
                    }

                    let favorite = self.meta_of(current).is_some_and(|meta| meta.favorite);
                    let star = widgets::icon_button(
                        ui,
                        28.0,
                        if favorite { p.accent } else { p.muted },
                        if favorite {
                            "Remover dos favoritos"
                        } else {
                            "Adicionar aos favoritos"
                        },
                        move |painter, rect, color| {
                            icons::star(painter, rect, color, favorite, 1.4);
                        },
                    );
                    if star.clicked() {
                        actions.push(Action::ToggleFavorite(current));
                    }

                    let emoji = widgets::icon_button(
                        ui,
                        28.0,
                        p.muted,
                        "Ícone da página",
                        |painter, rect, color| {
                            icons::smile(painter, rect, color, 1.4);
                        },
                    );
                    if emoji.clicked() {
                        actions.push(Action::OpenEmojiPicker(emoji.rect.left_bottom()));
                    }

                    let _ = zoom;
                }
            });
        });
        if page_id.is_some() {
            let updated_at = self.page.meta.updated_at;
            let age = unix_now().saturating_sub(updated_at).max(0);
            let absolute = show_absolute_edit_date(age, self.absolute_edit_date);
            ui.horizontal(|ui| {
                ui.add_space(6.0);
                let label = Label::new(
                    RichText::new(format_edit_date(updated_at, age, absolute))
                        .size(11.5)
                        .color(p.muted),
                )
                .selectable(false);
                if updated_at == 0 {
                    ui.add(label);
                } else {
                    let response = ui
                        .add(label.sense(Sense::click()))
                        .on_hover_cursor(CursorIcon::PointingHand)
                        .on_hover_text(if absolute {
                            "Mostrar tempo desde a edição"
                        } else {
                            "Mostrar data e hora da edição"
                        });
                    if response.clicked() {
                        self.absolute_edit_date = Some(!absolute);
                        ui.ctx().request_repaint();
                    }
                    if !absolute {
                        ui.ctx()
                            .request_repaint_after(Duration::from_secs((60 - age % 60) as u64));
                    }
                }
            });
        }
        ui.add_space(4.0);
    }

    fn page_icon(&mut self, ui: &mut Ui, actions: &mut Vec<Action>) {
        let p = self.palette;
        let zoom = self.zoom;
        let icon = self.page.meta.icon.clone();
        if icon.is_empty() {
            return;
        }
        let size = 52.0 * zoom;
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 0.0;
            ui.add_space(GUTTER - 4.0);
            let (rect, response) = ui.allocate_exact_size(vec2(size, size), Sense::click());
            let hover = ui.ctx().animate_bool_with_time(
                response.id.with("icon-hover"),
                response.hovered(),
                0.1,
            );
            if hover > 0.01 {
                let fill = Color32::from_rgba_unmultiplied(
                    p.hover.r(),
                    p.hover.g(),
                    p.hover.b(),
                    (p.hover.a() as f32 * hover) as u8,
                );
                ui.painter().rect_filled(rect, 10, fill);
            }
            ui.painter().text(
                rect.center(),
                Align2::CENTER_CENTER,
                &icon,
                FontId::new(size * 0.82, FontFamily::Proportional),
                p.text,
            );
            if response.hovered() {
                ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
            }
            if response.clicked() {
                actions.push(Action::OpenEmojiPicker(rect.left_bottom()));
            }
        });
        ui.add_space(4.0);
    }

    fn page_title(&mut self, ui: &mut Ui, actions: &mut Vec<Action>) {
        let _ = actions;
        let p = self.palette;
        let zoom = self.zoom;
        let page_id = self.current.unwrap_or(0);
        let te_id = title_te_id(page_id);
        let font = FontId::new(38.0 * zoom, family(FONT_SEMIBOLD));
        let line_height = 46.0 * zoom;
        let mut title = self.page.meta.title.clone();
        let text_width = (ui.available_width() - GUTTER).max(80.0);

        let mut layouter = |ui: &Ui, buf: &dyn TextBuffer, wrap: f32| -> Arc<egui::Galley> {
            let job = plain_job(buf.as_str(), font.clone(), p.text, wrap, line_height);
            ui.fonts_mut(|fonts| fonts.layout_job(job))
        };

        let pending_title = self
            .pending
            .as_ref()
            .is_some_and(|pending| pending.target == Focus::Title);
        if pending_title {
            let chars = self.page.meta.title.chars().count();
            let pending = self.pending.take().unwrap_or_default();
            let (start, end) = if pending.select_all {
                (0, chars)
            } else {
                pending.range.unwrap_or((chars, chars))
            };
            ui.memory_mut(|memory| memory.request_focus(te_id));
            if let Some(mut state) = TextEditState::load(ui.ctx(), te_id) {
                state.cursor.set_char_range(Some(CCursorRange::two(
                    CCursor::new(start.min(chars)),
                    CCursor::new(end.min(chars)),
                )));
                state.store(ui.ctx(), te_id);
            } else {
                let mut state = TextEditState::default();
                state.cursor.set_char_range(Some(CCursorRange::two(
                    CCursor::new(start.min(chars)),
                    CCursor::new(end.min(chars)),
                )));
                state.store(ui.ctx(), te_id);
            }
            self.focus = Focus::Title;
        }

        let output = ui
            .horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 0.0;
                ui.add_space(GUTTER);
                TextEdit::multiline(&mut title)
                    .id(te_id)
                    .font(font.clone())
                    .text_color(p.text)
                    .frame(Frame::NONE.inner_margin(Margin {
                        left: 0,
                        right: 0,
                        top: 2,
                        bottom: 4,
                    }))
                    .desired_width(text_width)
                    .desired_rows(1)
                    .hint_text(
                        RichText::new("Sem título")
                            .font(font.clone())
                            .color(p.faint),
                    )
                    .layouter(&mut layouter)
                    .show(ui)
            })
            .inner;

        if pending_title {
            ui.scroll_to_rect(output.response.rect, None);
        }

        if title != self.page.meta.title {
            self.page.meta.title = title;
            if let Some(current) = self.current
                && let Some(meta) = self.pages.iter_mut().find(|page| page.id == current)
            {
                meta.title = self.page.meta.title.clone();
            }
            self.dirty = true;
            self.last_edit = self.now;
        }

        if output.response.has_focus() {
            self.focus = Focus::Title;
        }
        self.title_galley = Some((output.galley.clone(), output.galley_pos));
        self.title_cursor = output
            .cursor_range
            .map(|range| (range.primary.index.0, range.secondary.index.0));
    }

    fn blocks(&mut self, ui: &mut Ui, viewport: Rect, editor_left: f32, actions: &mut Vec<Action>) {
        let text_width = (ui.available_width()).max(120.0);
        let column_left = ui.cursor().left();
        ui.spacing_mut().item_spacing.y = 0.0;
        self.hover_block = None;
        self.block_rects.clear();
        if self.spell.enabled() {
            self.spell.set_page(self.current);
        }

        // Any click in the editor drops the block selection.
        if self.block_selection.is_some()
            && !Self::format_bar_pointer(ui.ctx())
            && !egui::Popup::is_any_open(ui.ctx())
            && ui.input(|input| input.pointer.primary_pressed())
        {
            self.block_selection = None;
        }

        let count = self.page.blocks.len();
        let mut index = 0;
        let mut any_changed = false;
        // `viewport` is in content coordinates (0 = top of the document), so we
        // track the document offset ourselves instead of using screen-space
        // cursor positions (which would break virtualization as soon as the
        // user scrolls).
        let mut content_top = 0.0f32;

        while index < count {
            let (id, slot) = {
                let block = &self.page.blocks[index];
                let height = self
                    .block_heights
                    .get(&block.id)
                    .copied()
                    .unwrap_or_else(|| {
                        if block.kind == BlockKind::Image {
                            self.image_height(block.text.parse().ok(), text_width)
                        } else {
                            block.estimated_height(text_width - GUTTER, self.zoom)
                        }
                    });
                (block.id, (height + 2.0).max(10.0))
            };

            let forced = self.focus == Focus::Block(id)
                || self
                    .pending
                    .as_ref()
                    .is_some_and(|pending| pending.target == Focus::Block(id));
            let visible = (content_top + slot + 700.0 >= viewport.top()
                && content_top - 700.0 <= viewport.bottom())
                || forced;

            if !visible {
                if self.spell.enabled() {
                    let block = &self.page.blocks[index];
                    let (_, wait) = self
                        .spell
                        .ranges(id, block.kind, &block.text, self.now, false);
                    if let Some(wait) = wait {
                        ui.ctx()
                            .request_repaint_after(Duration::from_secs_f64(wait));
                    }
                }
                ui.add_space(slot);
                content_top += slot;
                index += 1;
                continue;
            }

            let selection_shape = ui.painter().add(Shape::Noop);
            let before = ui
                .input(|input| !input.events.is_empty())
                .then(|| self.editor_snapshot());
            let outcome = self.block_row(ui, index, text_width, column_left, editor_left, actions);
            if self.block_selected(index) {
                let rect = Rect::from_min_max(
                    pos2(column_left, outcome.rect.top()),
                    pos2(column_left + text_width, outcome.rect.bottom()),
                );
                ui.painter().set(
                    selection_shape,
                    Shape::rect_filled(rect, 4, self.palette.selection),
                );
            }
            if outcome.focused && self.block_selection.is_none() {
                self.focus = Focus::Block(id);
            }
            if let Some(range) = outcome.cursor {
                self.cursors.insert(id, range);
            }
            if outcome.changed {
                any_changed = true;
                let typing = ui.input(|input| {
                    input
                        .events
                        .iter()
                        .any(|event| matches!(event, egui::Event::Text(_)))
                        && !input
                            .events
                            .iter()
                            .any(|event| matches!(event, egui::Event::Paste(_)))
                });
                self.record_text_change(
                    before.unwrap_or_else(|| self.history.last.clone()),
                    typing,
                );
                let caret = outcome.cursor.map(|(a, b)| a.max(b));
                self.after_text_change(index, caret, actions);
            }
            if let Some((range, replacement)) = outcome.spell_replacement {
                self.block_selection = None;
                self.text_span = None;
                self.text_anchor = None;
                self.text_dragging = false;
                self.replace_block_text(id, range, &replacement);
                ui.ctx().request_repaint();
            }
            let measured = outcome.rect.height().max(8.0);
            self.block_heights.insert(id, measured);
            self.block_rows.insert(id, outcome.rows);
            self.block_rects.insert(id, outcome.rect);
            match outcome.galley {
                Some(galley) => self.block_galleys.insert(id, galley),
                None => self.block_galleys.remove(&id),
            };
            self.paint_span(
                ui,
                index,
                column_left,
                text_width,
                outcome.rect,
                outcome.span_shape,
            );
            content_top += measured + 2.0;
            if self.scroll_to == Some(id) {
                if !viewport.contains_rect(outcome.rect) {
                    ui.scroll_to_rect(outcome.rect.expand2(vec2(0.0, 40.0)), Some(Align::Center));
                }
                self.scroll_to = None;
            }
            ui.add_space(2.0);
            index += 1;
        }

        if self.scroll_to.is_some() {
            self.scroll_to = None;
        }

        // Clicking the empty area under the last block adds a new block.
        // Keep this area independent of the scroll offset, otherwise the
        // measured content height (and thus the scroll range) grows every frame.
        let remaining = (viewport.height() - content_top).max(0.0);
        let click_height = 220.0 + remaining;
        let (click_rect, click_response) =
            ui.allocate_exact_size(vec2(text_width, click_height), Sense::click());
        if click_response.clicked() {
            let id = self.trailing_empty_block();
            self.focus = Focus::Block(id);
            self.pending = Some(PendingFocus {
                target: Focus::Block(id),
                range: Some((0, 0)),
                select_all: false,
            });
            self.scroll_to = Some(id);
            actions.push(Action::FocusBlock { id, range: (0, 0) });
        }
        let _ = click_rect;

        if any_changed {
            self.dirty = true;
            self.last_edit = self.now;
        }

        if let Some(pending) = &self.pending
            && let Focus::Block(id) = pending.target
            && self.index_of(id).is_none()
        {
            self.pending = None;
        }
    }

    fn block_row(
        &mut self,
        ui: &mut Ui,
        index: usize,
        text_width: f32,
        column_left: f32,
        editor_left: f32,
        actions: &mut Vec<Action>,
    ) -> BlockOutcome {
        let p = self.palette;
        let zoom = self.zoom;
        let (id, kind, indent, checked, text, lang) = {
            let block = &self.page.blocks[index];
            (
                block.id,
                block.kind,
                block.indent,
                block.checked,
                block.text.clone(),
                block.lang.clone(),
            )
        };

        if kind == BlockKind::Divider {
            return self.divider_row(ui, text_width, column_left, id, actions);
        }
        if kind == BlockKind::Image {
            return self.image_row(ui, text_width, column_left, id, &text, actions);
        }

        let base_size = kind.font_size() * zoom;
        let line_factor = kind.line_height_factor();
        let line_height = base_size * line_factor;
        let (top_margin, bottom_margin) = kind.vertical_margins();
        let top_margin = top_margin * zoom;
        let bottom_margin = bottom_margin * zoom;
        let indent_px = indent as f32 * INDENT_WIDTH;
        let base_family = if kind.is_heading() {
            FONT_SEMIBOLD
        } else {
            FONT_BODY
        };
        let base_color = if checked { p.muted } else { p.text };
        let active = self.cursors.get(&id).copied();
        let focused_before = self.focus == Focus::Block(id);
        let is_code = kind == BlockKind::Code;
        let is_callout = kind == BlockKind::Callout;
        let is_quote = kind == BlockKind::Quote;

        let show_hint =
            focused_before || (self.page.blocks.len() == 1 && kind == BlockKind::Paragraph);
        let hint = if text.is_empty() && show_hint {
            Some(hint_for(kind))
        } else {
            None
        };
        let hint_font = FontId::new(base_size, family(base_family));

        let shape_idx = ui.painter().add(Shape::Noop);
        let span_shape = ui.painter().add(Shape::Noop);
        let row_start = ui.cursor().min;
        let mut new_text = text.clone();
        let mut changed = false;
        let mut focused = false;
        let mut cursor_range = None;
        let mut te_rect = Rect::NOTHING;
        let mut marker_rect = Rect::NOTHING;
        let mut te_id = Id::unique(("simion-block", id));
        let mut rows = 1usize;
        let mut galley = None;
        let mut toggle_todo = false;
        let mut spell_replacement = None;

        let base_family_owned = base_family.to_owned();
        let code_lang = lang.clone();
        let mut layouter = move |ui: &Ui, buf: &dyn TextBuffer, wrap: f32| -> Arc<egui::Galley> {
            let source = buf.as_str();
            let job = if is_code {
                let spans = syntax::highlight(source, &code_lang, &p);
                code_job(
                    source,
                    &spans,
                    FontId::new(base_size, family(FONT_MONO)),
                    p.text,
                    wrap,
                    line_height,
                )
            } else {
                let layout = markdown::parse_inline(source);
                inline_job(
                    source,
                    &layout,
                    base_size,
                    &base_family_owned,
                    line_factor,
                    base_color,
                    checked,
                    active,
                    &p,
                    wrap,
                )
            };
            ui.fonts_mut(|fonts| fonts.layout_job(job))
        };

        let margin_left: i8 = if is_code {
            12
        } else if is_callout {
            10
        } else {
            0
        };
        let margin_right: i8 = if is_code {
            36
        } else if is_callout {
            12
        } else {
            0
        };
        let margin_top: i8 = if is_code {
            10
        } else {
            top_margin.round() as i8
        };
        let margin_bottom: i8 = if is_code {
            10
        } else {
            bottom_margin.round() as i8
        };

        ui.horizontal_top(|ui| {
            ui.spacing_mut().item_spacing.x = 0.0;
            if indent_px > 0.0 {
                ui.add_space(indent_px);
            }

            let mark_gutter = !is_code;
            if mark_gutter {
                let marker_width = GUTTER;
                let marker_height = (top_margin + line_height).max(14.0);
                let sense = if kind == BlockKind::Todo {
                    Sense::click()
                } else {
                    Sense::hover()
                };
                let (rect, response) =
                    ui.allocate_exact_size(vec2(marker_width, marker_height), sense);
                marker_rect = rect;
                if kind == BlockKind::Todo {
                    if response.clicked() {
                        toggle_todo = true;
                    }
                    if response.hovered() {
                        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
                    }
                }
                let center_y = rect.top() + top_margin + line_height / 2.0;
                match kind {
                    BlockKind::Bullet => {
                        let center = pos2(rect.left() + 12.0, center_y);
                        let style = bullet_style(indent, checked, zoom, &p);
                        paint_bullet(ui.painter(), center, style);
                    }
                    BlockKind::Numbered => {
                        let label = numbered_marker(self.list_number(index), indent);
                        let color = if checked {
                            p.faint
                        } else {
                            mix_color(p.muted, p.faint, indent_fade(indent))
                        };
                        ui.painter().text(
                            pos2(rect.right() - 8.0, center_y),
                            Align2::RIGHT_CENTER,
                            label,
                            FontId::new(base_size * 0.95, family(FONT_BODY)),
                            color,
                        );
                    }
                    BlockKind::Todo => {
                        let size = 17.0 * zoom;
                        let box_rect = Rect::from_center_size(
                            pos2(rect.left() + 8.0 + size / 2.0, center_y),
                            Vec2::splat(size),
                        );
                        let alpha = todo_opacity(indent);
                        if checked {
                            let fill = if alpha < 1.0 {
                                p.accent.gamma_multiply(alpha)
                            } else {
                                p.accent
                            };
                            ui.painter().rect_filled(box_rect, 4, fill);
                            icons::check(
                                ui.painter(),
                                Rect::from_center_size(box_rect.center(), Vec2::splat(size * 0.8)),
                                Color32::WHITE,
                                1.9,
                            );
                        } else {
                            let stroke_color = if alpha < 1.0 {
                                p.faint.gamma_multiply(alpha)
                            } else {
                                p.faint
                            };
                            ui.painter().rect_stroke(
                                box_rect,
                                4,
                                Stroke::new(1.5, stroke_color),
                                egui::StrokeKind::Inside,
                            );
                        }
                    }
                    BlockKind::Callout => {
                        let emoji = {
                            let emoji = self.page.blocks[index].emoji.clone();
                            if emoji.is_empty() {
                                "💡".to_owned()
                            } else {
                                emoji
                            }
                        };
                        ui.painter().text(
                            pos2(rect.left() + 10.0, center_y),
                            Align2::LEFT_CENTER,
                            emoji,
                            FontId::new(base_size * 1.25, FontFamily::Proportional),
                            p.text,
                        );
                    }
                    _ => {}
                }
            }

            te_id = Id::unique(("simion-block", id));
            let available = ui.available_width().max(40.0);
            // Pending focus / selection for this block. Applied before the
            // text field runs so keys typed in this same frame land at the
            // new caret instead of being moved by it afterwards.
            let pending_here = self
                .pending
                .as_ref()
                .is_some_and(|pending| pending.target == Focus::Block(id));
            if pending_here {
                let chars = new_text.chars().count();
                let pending = self.pending.take().unwrap_or_default();
                let (start, end) = pending.range.unwrap_or((chars, chars));
                ui.memory_mut(|memory| memory.request_focus(te_id));
                let mut state = TextEditState::load(ui.ctx(), te_id).unwrap_or_default();
                state.cursor.set_char_range(Some(CCursorRange::two(
                    CCursor::new(start.min(chars)),
                    CCursor::new(end.min(chars)),
                )));
                state.store(ui.ctx(), te_id);
                focused = true;
            }

            // Tab presses `block_keys` did not take (an overlay was open) must
            // not insert "\t" either.
            if ui.memory(|memory| memory.has_focus(te_id)) {
                while self.consume_key(ui.ctx(), Key::Tab, Modifiers::NONE)
                    || self.consume_key(ui.ctx(), Key::Tab, Modifiers::SHIFT)
                {}
            }

            let te = TextEdit::multiline(&mut new_text)
                .id(te_id)
                .font(FontId::new(base_size, family(base_family)))
                .text_color(base_color)
                .frame(Frame::NONE.inner_margin(Margin {
                    left: margin_left,
                    right: margin_right,
                    top: margin_top,
                    bottom: margin_bottom,
                }))
                .desired_width(available)
                .desired_rows(1)
                // The document selection owns painting and clipboard events.
                .interactive(self.text_span.is_none())
                // Tab indents the block (see `block_keys`); without the lock
                // egui would move keyboard focus to the next widget.
                .event_filter(egui::EventFilter {
                    tab: true,
                    horizontal_arrows: true,
                    vertical_arrows: true,
                    // editor_keys owns Escape, including toolbar dismissal.
                    escape: true,
                });

            let te = if let Some(hint) = hint {
                te.hint_text(RichText::new(hint).font(hint_font.clone()).color(p.faint))
            } else {
                te
            };

            let output = te.layouter(&mut layouter).show(ui);
            // Keep the native text widget as the drag target. The document-level
            // controller uses its cached rect/galley before TextEdit handles events,
            // so a drag continues beyond this widget's bounds.
            let response = output.response.clone().interact(Sense::click_and_drag());
            te_rect = output.response.rect;
            rows = output.galley.rows.len().max(1);
            // Anchor to this frame's widget geometry, including the text inset.
            // A detached/cached galley origin must not turn screen-space y into
            // a position below every wrapped row (and select the last row).
            let text_origin = te_rect.min + vec2(margin_left as f32, margin_top as f32);
            galley = Some((output.galley.clone(), text_origin));
            let spell_menu = self
                .spell
                .enabled()
                .then(|| {
                    let (ranges, wait) =
                        self.spell
                            .ranges(id, kind, output.galley.text(), self.now, true);
                    if let Some(wait) = wait {
                        ui.ctx()
                            .request_repaint_after(Duration::from_secs_f64(wait));
                    }
                    spell_menu(
                        ui,
                        &response,
                        &output,
                        ranges,
                        zoom,
                        p.danger,
                        &mut self.spell_menu,
                    )
                })
                .flatten();
            if let Some(menu) = spell_menu {
                self.slash = None;
                match menu.show(&response, &p) {
                    Some(SpellMenuAction::Replace(replacement)) => {
                        spell_replacement = Some((menu.range, replacement));
                    }
                    Some(SpellMenuAction::Add) => {
                        actions.push(Action::AddSpellWord(menu.word.clone()));
                    }
                    Some(SpellMenuAction::Ignore) => {
                        self.spell.ignore_word(&menu.word);
                        ui.ctx().request_repaint();
                    }
                    None => {}
                }
            } else {
                self.block_context_menu(ui, &response, id, actions);
            }
            if output.response.changed() {
                changed = true;
            }
            if output.response.has_focus() {
                focused = true;
            }
            if let Some(range) = output.cursor_range {
                cursor_range = Some((range.primary.index.0, range.secondary.index.0));
            }

            // Ctrl/Cmd+click opens links.
            let command = ui.input(|input| input.modifiers.command || input.modifiers.ctrl);
            if command
                && output.response.hovered()
                && let Some(pointer) = ui.input(|input| input.pointer.hover_pos())
            {
                let local = pointer - text_origin;
                let ccursor = output.galley.cursor_from_pos(local);
                let byte = markdown::char_to_byte(&new_text, ccursor.index.0);
                let layout = markdown::parse_inline(&new_text);
                if let Some((_, url)) = layout
                    .links
                    .iter()
                    .find(|(range, _)| range.start <= byte && byte < range.end)
                {
                    ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
                    if output.response.clicked() {
                        open_url(url);
                    }
                }
            }
        });

        if toggle_todo {
            actions.push(Action::ToggleTodo(id));
        }

        let row_rect = Rect::from_min_max(
            pos2(row_start.x, row_start.y),
            pos2(
                te_rect.right().max(marker_rect.right()),
                te_rect.bottom().max(marker_rect.bottom()),
            ),
        )
        .expand2(vec2(0.0, 0.0));

        if new_text != text {
            if let Some(block) = self.page.blocks.get_mut(index) {
                block.text = new_text;
            }
            changed = true;
        }

        // Backgrounds.
        if is_code {
            ui.painter()
                .set(shape_idx, Shape::rect_filled(te_rect, 9, p.code_bg));
        } else if is_callout {
            let rect = Rect::from_min_max(
                pos2(row_start.x + indent_px, te_rect.top()),
                pos2(te_rect.right(), te_rect.bottom()),
            );
            ui.painter()
                .set(shape_idx, Shape::rect_filled(rect, 9, p.callout_bg));
        } else if is_quote {
            let rect = Rect::from_min_size(
                pos2(row_start.x + indent_px + 2.0, row_rect.top() + 1.0),
                vec2(3.0, (row_rect.height() - 2.0).max(6.0)),
            );
            ui.painter()
                .set(shape_idx, Shape::rect_filled(rect, 2, p.quote_bar));
        }

        let margin_right = if kind == BlockKind::Todo {
            marker_rect.left()
        } else {
            te_rect.left()
        };
        let margin_rect = Rect::from_min_max(
            pos2(editor_left, row_rect.top()),
            pos2(margin_right.max(editor_left), row_rect.bottom()),
        );
        let margin_response = if margin_rect.width() > 0.0 && margin_rect.height() > 0.0 {
            Some(ui.interact(
                margin_rect,
                Id::unique(("simion-row-margin", id)),
                Sense::click(),
            ))
        } else {
            None
        };

        let handle_clicked = self.hover_handles(ui, id, column_left, row_rect, actions);
        if !handle_clicked
            && !toggle_todo
            && margin_response.is_some_and(|response| response.clicked())
        {
            self.focus = Focus::Block(id);
            self.pending = Some(PendingFocus {
                target: Focus::Block(id),
                range: Some((0, 0)),
                select_all: false,
            });
            ui.memory_mut(|memory| memory.request_focus(te_id));
        }

        // Copy button for code blocks, on hover.
        if is_code && self.hover_block == Some(id) {
            let button_rect = Rect::from_min_size(
                pos2(te_rect.right() - 30.0, te_rect.top() + 8.0),
                Vec2::splat(22.0),
            );
            let response = ui.interact(
                button_rect,
                Id::unique(("simion-code-copy", id)),
                Sense::click(),
            );
            if response.hovered() {
                ui.painter().rect_filled(button_rect, 5, p.active);
            }
            icons::copy(
                ui.painter(),
                Rect::from_center_size(button_rect.center(), Vec2::splat(16.0)),
                p.muted,
                1.4,
            );
            if response.clicked() {
                actions.push(Action::CopyBlock(id));
            }
            let _ = response.on_hover_text("Copiar código");
        }

        // Language picker, left of the copy button.
        let lang_menu_here = self.code_lang_menu.is_some_and(|(menu, _)| menu == id);
        if is_code && (self.hover_block == Some(id) || lang_menu_here) {
            let galley = ui.painter().layout_no_wrap(
                format!("{} ▾", lang_label(&lang)),
                FontId::new(11.5 * zoom, family(FONT_BODY)),
                p.muted,
            );
            let width = galley.size().x + 14.0;
            let button_rect = Rect::from_min_size(
                pos2(te_rect.right() - 34.0 - width, te_rect.top() + 8.0),
                vec2(width, 22.0),
            );
            let response = ui.interact(
                button_rect,
                Id::unique(("simion-code-lang", id)),
                Sense::click(),
            );
            if response.hovered() || lang_menu_here {
                ui.painter().rect_filled(button_rect, 5, p.active);
                ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
            }
            ui.painter().galley(
                pos2(
                    button_rect.left() + 7.0,
                    button_rect.center().y - galley.size().y / 2.0,
                ),
                galley,
                p.muted,
            );
            if response.clicked() {
                actions.push(Action::OpenCodeLangMenu(
                    id,
                    pos2(button_rect.left(), button_rect.bottom() + 4.0),
                ));
            }
            let _ = response.on_hover_text("Linguagem");
        }

        // Keep a recognizable language tag for code visually.
        if is_code && !lang.is_empty() && self.hover_block != Some(id) && !lang_menu_here {
            let rect = Rect::from_min_size(
                pos2(te_rect.right() - 12.0, te_rect.bottom() - 2.0),
                vec2(0.0, 0.0),
            );
            ui.painter().text(
                rect.left_top() - vec2(0.0, 18.0),
                Align2::RIGHT_TOP,
                lang_label(&lang),
                FontId::new(10.5 * zoom, family(FONT_MONO)),
                p.faint,
            );
        }

        let _ = base_size;
        if focused && self.block_selection.is_none() {
            self.focus = Focus::Block(id);
        }

        BlockOutcome {
            changed,
            focused,
            span_shape,
            cursor: cursor_range,
            rect: row_rect,
            rows,
            galley,
            spell_replacement,
        }
    }

    fn image_height(&self, asset_id: Option<u64>, text_width: f32) -> f32 {
        let width = (text_width - GUTTER).max(40.0);
        match asset_id.and_then(|id| self.asset_sizes.get(&id).copied()) {
            Some((asset_width, asset_height)) if asset_width > 0 => {
                (width * asset_height as f32 / asset_width as f32 + 8.0).max(60.0)
            }
            _ => 220.0 * self.zoom,
        }
    }

    fn image_row(
        &mut self,
        ui: &mut Ui,
        text_width: f32,
        column_left: f32,
        id: u64,
        text: &str,
        actions: &mut Vec<Action>,
    ) -> BlockOutcome {
        let p = self.palette;
        let zoom = self.zoom;
        let asset_id = text.parse::<u64>().ok();
        let row_start = ui.cursor().min;
        let width = (text_width - GUTTER).max(40.0);
        let height = self.image_height(asset_id, text_width);
        let (rect, response) = ui.allocate_exact_size(vec2(text_width, height), Sense::click());
        let multi_selected = self
            .block_selection_range()
            .is_some_and(|(lo, hi)| lo != hi);
        if multi_selected {
            self.block_context_menu(ui, &response, id, actions);
        } else if response.secondary_clicked() {
            let pos = response
                .interact_pointer_pos()
                .unwrap_or_else(|| rect.center());
            actions.push(Action::OpenBlockMenu(id, pos));
        }

        let image_rect = Rect::from_min_size(
            pos2(rect.left() + GUTTER, rect.top() + 4.0),
            vec2(width, (height - 8.0).max(1.0)),
        );
        let texture = asset_id
            .filter(|asset_id| self.ensure_texture(ui.ctx(), *asset_id))
            .and_then(|asset_id| self.textures.get(&asset_id).map(|texture| texture.id()));
        if let Some(texture) = texture {
            ui.painter().image(
                texture,
                image_rect,
                Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)),
                Color32::WHITE,
            );
        } else {
            ui.painter().rect_filled(image_rect, 8, p.hover);
            ui.painter().rect_stroke(
                image_rect,
                8,
                Stroke::new(1.0, p.border),
                egui::StrokeKind::Inside,
            );
            ui.painter().text(
                image_rect.center(),
                Align2::CENTER_CENTER,
                "Imagem indisponível",
                FontId::new(13.0 * zoom, family(FONT_BODY)),
                p.muted,
            );
        }

        let row_rect = Rect::from_min_max(row_start, rect.max);
        self.hover_handles(ui, id, column_left, row_rect, actions);
        BlockOutcome {
            changed: false,
            focused: false,
            span_shape: ui.painter().add(Shape::Noop),
            cursor: None,
            rect: row_rect,
            rows: 1,
            galley: None,
            spell_replacement: None,
        }
    }

    /// Loads and caches the texture for `asset_id`. Failed/missing assets are
    /// cached too, so a broken reference costs one decode per page opening.
    pub(crate) fn ensure_texture(&mut self, ctx: &egui::Context, asset_id: u64) -> bool {
        if self.textures.contains_key(&asset_id) {
            return true;
        }
        if self.broken_assets.contains(&asset_id) {
            return false;
        }
        let Some(asset) = self
            .store
            .as_ref()
            .and_then(|store| store.asset(asset_id).ok().flatten())
        else {
            self.broken_assets.insert(asset_id);
            return false;
        };
        let Ok((rgba, width, height)) = images::decode(&asset.bytes) else {
            self.broken_assets.insert(asset_id);
            return false;
        };
        let texture = ctx.load_texture(
            format!("simion-image-{asset_id}"),
            egui::ColorImage::from_rgba_unmultiplied([width as usize, height as usize], &rgba),
            egui::TextureOptions::LINEAR,
        );
        self.asset_sizes.insert(asset_id, (width, height));
        self.textures.insert(asset_id, texture);
        true
    }

    fn divider_row(
        &mut self,
        ui: &mut Ui,
        text_width: f32,
        column_left: f32,
        id: u64,
        actions: &mut Vec<Action>,
    ) -> BlockOutcome {
        let p = self.palette;
        let zoom = self.zoom;
        let row_start = ui.cursor().min;
        let (rect, response) =
            ui.allocate_exact_size(vec2(text_width, 24.0 * zoom), Sense::click());
        self.block_context_menu(ui, &response, id, actions);
        let y = rect.center().y;
        ui.painter().rect_filled(
            Rect::from_min_size(pos2(rect.left(), y - 0.75), vec2(rect.width(), 1.5)),
            0,
            p.border,
        );
        let row_rect = Rect::from_min_max(row_start, rect.max);
        self.hover_handles(ui, id, column_left, row_rect, actions);
        BlockOutcome {
            changed: false,
            focused: false,
            span_shape: ui.painter().add(Shape::Noop),
            cursor: None,
            rect: row_rect,
            rows: 1,
            galley: None,
            spell_replacement: None,
        }
    }

    fn hover_handles(
        &mut self,
        ui: &Ui,
        id: u64,
        column_left: f32,
        row_rect: Rect,
        actions: &mut Vec<Action>,
    ) -> bool {
        let p = self.palette;
        let overlays_open = self.slash.is_some()
            || self.block_menu.is_some()
            || self.page_menu.is_some()
            || self.emoji_picker.is_some()
            || self.search.open
            || self.shortcuts_open
            || self.markdown_open
            || self.history_open
            || self.image_viewer.is_some()
            || self.confirm_delete.is_some();
        if overlays_open {
            return false;
        }
        let zone = Rect::from_min_max(
            pos2(column_left - 46.0, row_rect.top() - 3.0),
            pos2(row_rect.right() + 6.0, row_rect.bottom() + 3.0),
        );
        if !ui.rect_contains_pointer(zone) {
            return false;
        }
        self.hover_block = Some(id);

        let plus_rect = Rect::from_min_size(
            pos2(column_left - 26.0, row_rect.top() + 1.0),
            Vec2::splat(20.0),
        );
        let grip_rect = Rect::from_min_size(
            pos2(column_left - 46.0, row_rect.top() + 1.0),
            Vec2::splat(20.0),
        );

        let plus = ui.interact(plus_rect, Id::unique(("simion-plus", id)), Sense::click());
        let grip = ui.interact(grip_rect, Id::unique(("simion-grip", id)), Sense::click());

        for (rect, response, icon, tip) in [
            (&plus_rect, &plus, 0u8, "Inserir bloco abaixo"),
            (&grip_rect, &grip, 1u8, "Opções do bloco"),
        ] {
            if response.hovered() {
                ui.painter().rect_filled(*rect, 5, p.hover);
            }
            let color = if response.hovered() { p.text } else { p.muted };
            let icon_rect = Rect::from_center_size(rect.center(), Vec2::splat(15.0));
            if icon == 0 {
                icons::plus(ui.painter(), icon_rect, color, 1.4);
            } else {
                icons::grip(ui.painter(), icon_rect, color);
            }
            let _ = tip;
        }

        let mut handle_clicked = false;
        if plus.clicked() {
            actions.push(Action::InsertBelow(id));
            handle_clicked = true;
        }
        if plus.hovered() {
            ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
        }
        if grip.clicked() {
            actions.push(Action::OpenBlockMenu(id, grip_rect.left_bottom()));
            handle_clicked = true;
        }
        if grip.hovered() {
            ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
        }
        handle_clicked
    }

    fn list_number(&self, index: usize) -> usize {
        let current = &self.page.blocks[index];
        let mut number = 1;
        let mut i = index;
        while i > 0 {
            i -= 1;
            let block = &self.page.blocks[i];
            if block.indent > current.indent {
                continue;
            }
            if block.kind == BlockKind::Numbered && block.indent == current.indent {
                number += 1;
            } else {
                break;
            }
        }
        number
    }

    // -----------------------------------------------------------------------
    // Text change side effects: markdown shortcuts and the slash menu
    // -----------------------------------------------------------------------

    fn after_text_change(&mut self, index: usize, caret: Option<usize>, actions: &mut Vec<Action>) {
        let Some(block) = self.page.blocks.get(index) else {
            return;
        };
        let id = block.id;
        let text = block.text.clone();
        let kind = block.kind;
        let caret = caret.unwrap_or_else(|| text.chars().count());
        // Markdown block shortcuts ("# ", "- ", "```" …), typed at the start
        // of the block. Text after the caret is kept, like in Notion.
        if let Some((new_kind, prefix_chars)) = markdown::shortcut_for_before_caret(&text, caret) {
            let rest: String = text.chars().skip(prefix_chars).collect();
            let applies = kind.accepts_text()
                && kind != BlockKind::Code
                && kind != new_kind
                && (new_kind != BlockKind::Divider || rest.is_empty());
            if applies {
                self.begin_change();
                if let Some(block) = self.page.blocks.get_mut(index) {
                    block.kind = new_kind;
                    block.text = rest;
                    if new_kind == BlockKind::Todo {
                        block.checked = false;
                    }
                    if new_kind == BlockKind::Callout {
                        block.emoji = "💡".to_owned();
                    }
                }
                self.end_change();
                self.pending = Some(PendingFocus {
                    target: Focus::Block(id),
                    range: Some((0, 0)),
                    select_all: false,
                });
                if new_kind == BlockKind::Divider {
                    let new_id = self.ids.next();
                    self.begin_change();
                    self.page.blocks.insert(
                        index + 1,
                        crate::model::Block::new(new_id, BlockKind::Paragraph),
                    );
                    self.end_change();
                    self.pending = Some(PendingFocus {
                        target: Focus::Block(new_id),
                        range: Some((0, 0)),
                        select_all: false,
                    });
                    // The divider has no text field; the caret goes below it.
                    actions.push(Action::FocusBlock {
                        id: new_id,
                        range: (0, 0),
                    });
                    return;
                }
                actions.push(Action::FocusBlock { id, range: (0, 0) });
                return;
            }
        }

        // Slash menu: only for a "/" at a word boundary right before the caret.
        if let Some((start, query)) = markdown::slash_query_before_caret(&text, caret) {
            self.slash = Some(crate::app::SlashState {
                block: id,
                start,
                query,
                selected: 0,
            });
            self.popup_guard = self.now + 0.2;
            return;
        }
        if self.slash.as_ref().is_some_and(|slash| slash.block == id) {
            self.slash = None;
        }
    }

    // -----------------------------------------------------------------------
    // Keyboard handling for blocks
    // -----------------------------------------------------------------------

    fn paste_lines(&mut self, ctx: &egui::Context, id: u64, text: &str) {
        let Some(index) = self.index_of(id) else {
            return;
        };
        let original = self.page.blocks[index].clone();
        let (a, b) = self.cursor_range_for(ctx, id).unwrap_or((0, 0));
        let start = markdown::char_to_byte(&original.text, a.min(b));
        let end = markdown::char_to_byte(&original.text, a.max(b));
        let prefix = &original.text[..start];
        let suffix = &original.text[end..];
        let normalized = text.replace("\r\n", "\n");
        let lines: Vec<_> = normalized.split('\n').collect();
        let append = start == original.text.len() && !original.text.is_empty();
        let mut blocks = Vec::new();
        if append {
            blocks.push(original.clone());
        }
        for (i, line) in lines.iter().enumerate() {
            let mut block = original.clone();
            if i != 0 || append {
                block.id = self.ids.next();
            }
            block.text = if i == 0 && !append {
                format!("{prefix}{line}")
            } else {
                (*line).to_owned()
            };
            blocks.push(block);
        }
        let last = blocks.last_mut().unwrap();
        let caret = last.text.chars().count();
        last.text.push_str(suffix);
        let last_id = last.id;
        self.begin_change();
        self.page.blocks.splice(index..=index, blocks);
        self.end_change();
        self.focus_block(last_id, caret);
    }

    pub(crate) fn sync_editor_cursor(&mut self, ctx: &egui::Context) {
        // Read native selection before structural commands remove or split widgets.
        if self.pending.is_some() {
            return;
        }
        if let Focus::Block(id) = self.focus
            && let Some(range) = TextEditState::load(ctx, block_te_id(id))
                .and_then(|state| state.cursor.char_range())
        {
            self.cursors
                .insert(id, (range.primary.index.0, range.secondary.index.0));
        }
    }

    pub fn editor_keys(&mut self, ctx: &egui::Context) {
        if self.format_bar_input(ctx) {
            return;
        }
        self.sync_editor_cursor(ctx);
        if ctx.input(|input| {
            input.events.iter().any(|event| {
                matches!(
                    event,
                    egui::Event::PointerButton { pressed: true, .. }
                        | egui::Event::Paste(_)
                        | egui::Event::Key {
                            pressed: true,
                            key: Key::ArrowLeft
                                | Key::ArrowRight
                                | Key::ArrowUp
                                | Key::ArrowDown
                                | Key::Home
                                | Key::End,
                            ..
                        }
                )
            })
        }) {
            self.history.typing = None;
        }
        if let Some((id, text)) = self.pending_paste.take() {
            self.paste_lines(ctx, id, &text);
            return;
        }

        // Consume duplication before text/selection handlers or TextEdit can
        // interpret Ctrl+D as a native text-editing command on Linux.
        let duplicate_range = self.block_selection_range().or_else(|| match self.focus {
            Focus::Block(id) => self.index_of(id).map(|index| (index, index)),
            _ => None,
        });
        if let Some((lo, hi)) = duplicate_range
            && self.consume_pub(ctx, Key::D, Modifiers::COMMAND)
        {
            self.text_span = None;
            self.text_anchor = None;
            self.duplicate_range(lo, hi);
            return;
        }
        self.span_pointer(ctx);
        if self.text_span.is_some() {
            if self.consume_pub(ctx, Key::A, Modifiers::COMMAND) {
                self.select_all_text(ctx);
                return;
            }
            for (key, last) in [(Key::Home, false), (Key::End, true)] {
                if self.consume_pub(ctx, key, Modifiers::COMMAND | Modifiers::SHIFT) {
                    self.select_to_document_edge(ctx, last, None);
                    return;
                }
            }
        }
        if self.span_keys(ctx) {
            return;
        }
        if self.block_selection_range().is_some() {
            for (key, delta) in [(Key::ArrowUp, -1), (Key::ArrowDown, 1)] {
                if self.consume_pub(ctx, key, Modifiers::COMMAND | Modifiers::SHIFT) {
                    self.apply_block_context(BlockContextAction::Move(delta), ctx);
                    return;
                }
            }
        }
        if self.block_selection.is_some() && self.selection_keys(ctx) {
            return;
        }
        if self.consume_pub(ctx, Key::Escape, Modifiers::NONE) {
            // Esc on a block selects it, like Notion; arrows then move the
            // selection and Esc / Enter go back to editing.
            match self.focus {
                Focus::Block(id) if self.index_of(id).is_some() => {
                    if let Some((a, b)) = self.cursor_range_for(ctx, id)
                        && a != b
                    {
                        self.focus_block(id, b);
                    } else {
                        self.start_block_selection(ctx, id);
                    }
                }
                _ => self.focus = Focus::None,
            }
            return;
        }

        match self.focus {
            Focus::Title => self.title_keys(ctx),
            Focus::Block(id) => self.block_keys(ctx, id),
            Focus::None => {}
        }
    }

    fn title_keys(&mut self, ctx: &egui::Context) {
        let title = self.page.meta.title.clone();
        let chars = title.chars().count();
        let (a, b) = self.title_cursor.unwrap_or((chars, chars));
        let (start, end) = (a.min(b).min(chars), a.max(b).min(chars));

        if self.consume_pub(ctx, Key::Enter, Modifiers::NONE) {
            self.focus_first_block(None);
            return;
        }

        if start != end {
            return;
        }
        if self.consume_pub(ctx, Key::ArrowDown, Modifiers::NONE) {
            self.focus_first_block(None);
        }
    }

    /// From the title into the first text block: on its first row at `x`
    /// (screen space), or at its start. An empty page gets a paragraph.
    fn focus_first_block(&mut self, x: Option<f32>) {
        let first = self
            .page
            .blocks
            .iter()
            .position(|block| block.kind.accepts_text());
        let id = match first {
            Some(index) => self.page.blocks[index].id,
            None => {
                let id = self.ids.next();
                self.begin_change();
                self.page
                    .blocks
                    .insert(0, crate::model::Block::new(id, BlockKind::Paragraph));
                self.end_change();
                id
            }
        };
        let caret = x
            .zip(self.block_galleys.get(&id))
            .map_or(0, |(x, (galley, pos))| caret_at_row_x(galley, 0, x - pos.x));
        self.focus_block(id, caret);
    }

    fn focus_block(&mut self, id: u64, caret: usize) {
        self.cursors.insert(id, (caret, caret));
        self.focus = Focus::Block(id);
        self.pending = Some(PendingFocus {
            target: Focus::Block(id),
            range: Some((caret, caret)),
            select_all: false,
        });
        self.scroll_to = Some(id);
    }

    fn focus_title(&mut self, caret: usize) {
        self.focus = Focus::Title;
        self.pending = Some(PendingFocus {
            target: Focus::Title,
            range: Some((caret, caret)),
            select_all: false,
        });
    }

    /// Nearest block above `index` that takes text (dividers are skipped).
    fn prev_text_block(&self, index: usize) -> Option<usize> {
        (0..index)
            .rev()
            .find(|i| self.page.blocks[*i].kind.accepts_text())
    }

    /// Nearest block below `index` that takes text (dividers are skipped).
    fn next_text_block(&self, index: usize) -> Option<usize> {
        (index + 1..self.page.blocks.len()).find(|i| self.page.blocks[*i].kind.accepts_text())
    }

    /// ↑ on the first row (or ← at the start): into the block above, on its
    /// last row at `x`, else at its end. Above the first block is the title.
    fn focus_above(&mut self, index: usize, x: Option<f32>) {
        let last_row_at = |x: f32, (galley, pos): &(Arc<egui::Galley>, egui::Pos2)| {
            caret_at_row_x(galley, galley.rows.len().saturating_sub(1), x - pos.x)
        };
        match self.prev_text_block(index) {
            Some(previous) => {
                let id = self.page.blocks[previous].id;
                let length = self.page.blocks[previous].text.chars().count();
                let caret = x
                    .zip(self.block_galleys.get(&id))
                    .map_or(length, |(x, laid)| last_row_at(x, laid));
                self.focus_block(id, caret);
            }
            None => {
                let length = self.page.meta.title.chars().count();
                self.focus_title(length);
            }
        }
    }

    /// ↓ on the last row (or → at the end): into the block below, on its
    /// first row at `x`, else at its start. Nothing below: stay.
    fn focus_below(&mut self, index: usize, x: Option<f32>) {
        if let Some(next) = self.next_text_block(index) {
            let id = self.page.blocks[next].id;
            let caret = x
                .zip(self.block_galleys.get(&id))
                .map_or(0, |(x, (galley, pos))| {
                    let local_x = x - pos.x;
                    let fits = galley.rows.first().is_some_and(|row| {
                        local_x >= row.pos.x && local_x <= row.pos.x + row.size.x
                    });
                    if fits {
                        caret_at_row_x(galley, 0, local_x)
                    } else {
                        0
                    }
                });
            self.focus_block(id, caret);
        }
    }

    fn select_all_text(&mut self, ctx: &egui::Context) {
        let Some((last_index, last_block)) = self
            .page
            .blocks
            .iter()
            .enumerate()
            .rfind(|(_, block)| block.kind.accepts_text())
        else {
            return;
        };
        let head = (last_index, last_block.text.chars().count());
        self.activate_span(
            ctx,
            TextSpan {
                anchor: (0, 0),
                head,
            },
        );
    }

    fn select_to_document_edge(
        &mut self,
        ctx: &egui::Context,
        last: bool,
        focused: Option<(usize, usize)>,
    ) {
        let target = if last {
            self.page
                .blocks
                .iter()
                .enumerate()
                .rfind(|(_, block)| block.kind.accepts_text())
        } else {
            self.page
                .blocks
                .iter()
                .enumerate()
                .find(|(_, block)| block.kind.accepts_text())
        };
        let Some((target_index, target_block)) = target else {
            return;
        };
        let clamp = |(idx, off): (usize, usize)| {
            self.page
                .blocks
                .get(idx)
                .map(|block| (idx, off.min(block.text.chars().count())))
        };
        let Some(anchor) = self
            .text_span
            .map(|span| span.anchor)
            .and_then(clamp)
            .or_else(|| self.text_anchor.and_then(clamp))
            .or_else(|| focused.and_then(clamp))
        else {
            return;
        };
        let head = (
            target_index,
            if last {
                target_block.text.chars().count()
            } else {
                0
            },
        );
        self.activate_span(ctx, TextSpan { anchor, head });
    }

    fn block_keys(&mut self, ctx: &egui::Context, id: u64) {
        let Some(index) = self.index_of(id) else {
            self.focus = Focus::None;
            return;
        };
        let kind = self.page.blocks[index].kind;
        let text_len = self.page.blocks[index].text.chars().count();
        let (selection_start, selection_end) = self
            .cursor_range_for(ctx, id)
            .or_else(|| self.cursors.get(&id).copied())
            .unwrap_or((text_len, text_len));
        for (key, last) in [(Key::Home, false), (Key::End, true)] {
            if self.consume_pub(ctx, key, Modifiers::COMMAND | Modifiers::SHIFT) {
                let caret = TextEditState::load(ctx, block_te_id(id))
                    .and_then(|state| state.cursor.char_range())
                    .map(|range| range.secondary.index.0)
                    .or_else(|| self.cursors.get(&id).map(|(_, secondary)| *secondary))
                    .unwrap_or(selection_end)
                    .min(text_len);
                self.select_to_document_edge(ctx, last, Some((index, caret)));
                return;
            }
        }
        for (key, last) in [(Key::Home, false), (Key::End, true)] {
            if self.consume_pub(ctx, key, Modifiers::COMMAND) {
                let target = if last {
                    self.page
                        .blocks
                        .iter()
                        .rfind(|block| block.kind.accepts_text())
                } else {
                    self.page
                        .blocks
                        .iter()
                        .find(|block| block.kind.accepts_text())
                };
                if let Some(block) = target {
                    self.text_anchor = None;
                    self.focus_block(block.id, if last { block.text.chars().count() } else { 0 });
                }
                return;
            }
        }
        let has_selection = selection_start != selection_end;
        let caret = selection_end.min(text_len);

        for (key, forward) in [(Key::ArrowRight, true), (Key::ArrowLeft, false)] {
            let range = self.cursor_range_for(ctx, id).unwrap_or((caret, caret));
            let head = range.0;
            if ((forward && head == text_len && index + 1 < self.page.blocks.len())
                || (!forward && head == 0 && index > 0))
                && self.consume_pub(ctx, key, Modifiers::SHIFT)
            {
                let next = if forward { index + 1 } else { index - 1 };
                let offset = if forward {
                    0
                } else {
                    self.page.blocks[next].text.chars().count()
                };
                self.activate_span(
                    ctx,
                    TextSpan {
                        anchor: (index, range.1),
                        head: (next, offset),
                    },
                );
                return;
            }
        }
        if kind.accepts_text() {
            if let Some(action) = consume_inline_format_action(ctx) {
                if action == 4 {
                    self.insert_link(id, (selection_start, selection_end));
                } else {
                    self.inline_toggle(
                        INLINE_FORMAT_MARKERS[action],
                        id,
                        (selection_start, selection_end),
                    );
                }
                return;
            }
            if self.consume_pub(ctx, Key::Num1, Modifiers::COMMAND | Modifiers::ALT) {
                self.transform_block(id, BlockKind::Heading1);
                return;
            }
            if self.consume_pub(ctx, Key::Num2, Modifiers::COMMAND | Modifiers::ALT) {
                self.transform_block(id, BlockKind::Heading2);
                return;
            }
            if self.consume_pub(ctx, Key::Num3, Modifiers::COMMAND | Modifiers::ALT) {
                self.transform_block(id, BlockKind::Heading3);
                return;
            }
            if self.consume_pub(ctx, Key::Num0, Modifiers::COMMAND | Modifiers::ALT) {
                self.transform_block(id, BlockKind::Paragraph);
                return;
            }
        }

        if self.consume_pub(ctx, Key::Tab, Modifiers::NONE) {
            if kind == BlockKind::Code {
                self.edit_code_tab(id, (selection_start, selection_end), false);
            } else {
                self.adjust_indent(id, 1);
            }
            return;
        }
        if self.consume_pub(ctx, Key::Tab, Modifiers::SHIFT) {
            if kind == BlockKind::Code {
                self.edit_code_tab(id, (selection_start, selection_end), true);
            } else {
                self.adjust_indent(id, -1);
            }
            return;
        }
        // Notion's move shortcut. Left to the text field it would select up
        // to the start and the next key would replace the text.
        if self.consume_pub(ctx, Key::ArrowUp, Modifiers::COMMAND | Modifiers::SHIFT) {
            self.move_block(id, -1);
            return;
        }
        if self.consume_pub(ctx, Key::ArrowDown, Modifiers::COMMAND | Modifiers::SHIFT) {
            self.move_block(id, 1);
            return;
        }
        // Ctrl+A selects the entire document as a textual span on first press.
        if self.consume_pub(ctx, Key::A, Modifiers::COMMAND) {
            self.select_all_text(ctx);
            return;
        }
        // Shift+↑/↓ selects this block when no text is selected, or when the
        // text selection already reaches the start / end of the block. The
        // range comes from the text field's own state, not `self.cursors`.
        let cursor_range = self.cursor_range_for(ctx, id);
        let empty_selection = cursor_range.is_none_or(|(a, b)| a == b);
        if (empty_selection || cursor_range.is_some_and(|(start, _)| start == 0))
            && self.consume_pub(ctx, Key::ArrowUp, Modifiers::SHIFT)
        {
            self.start_block_selection(ctx, id);
            return;
        }
        if (empty_selection || cursor_range.is_some_and(|(_, end)| end >= text_len))
            && self.consume_pub(ctx, Key::ArrowDown, Modifiers::SHIFT)
        {
            self.start_block_selection(ctx, id);
            return;
        }
        if self.consume_pub(ctx, Key::ArrowUp, Modifiers::ALT) {
            self.move_block(id, -1);
            return;
        }
        if self.consume_pub(ctx, Key::ArrowDown, Modifiers::ALT) {
            self.move_block(id, 1);
            return;
        }

        if kind.accepts_text() && self.consume_pub(ctx, Key::Enter, Modifiers::SHIFT) {
            self.replace_block_text(id, (selection_start, selection_end), "\n");
            return;
        }

        if kind != BlockKind::Code && self.consume_pub(ctx, Key::Enter, Modifiers::NONE) {
            let indent = self.page.blocks[index].indent;
            if text_len == 0 && kind.is_list() && indent > 0 {
                // Notion first moves an empty nested item one level out.
                self.adjust_indent(id, -1);
            } else if text_len == 0 && (kind.is_list() || kind == BlockKind::Quote) {
                // An empty list item (or quote) leaves the list. An empty
                // heading stays and a paragraph opens below it.
                self.transform_block(id, BlockKind::Paragraph);
            } else if !has_selection && caret == 0 && text_len > 0 {
                self.insert_block_above(id);
            } else {
                self.split_block(id, (selection_start, selection_end));
            }
            return;
        }

        if !has_selection && caret == 0 && self.consume_pub(ctx, Key::Backspace, Modifiers::NONE) {
            self.backspace_block(id);
            return;
        }
        if !has_selection
            && caret == text_len
            && self.consume_pub(ctx, Key::Delete, Modifiers::NONE)
        {
            self.delete_merge_forward(id);
            return;
        }

        // With text selected the text field adjusts the selection itself.
        if has_selection || !kind.accepts_text() {
            return;
        }

        // ←/→ (and Ctrl+←/→) at the edge of the block cross into the next one.
        if caret == 0
            && self.prev_text_block(index).is_some()
            && (self.consume_pub(ctx, Key::ArrowLeft, Modifiers::NONE)
                || self.consume_pub(ctx, Key::ArrowLeft, Modifiers::COMMAND))
        {
            self.focus_above(index, None);
            return;
        }
        if caret == text_len
            && self.next_text_block(index).is_some()
            && (self.consume_pub(ctx, Key::ArrowRight, Modifiers::NONE)
                || self.consume_pub(ctx, Key::ArrowRight, Modifiers::COMMAND))
        {
            self.focus_below(index, None);
            return;
        }

        // ↑/↓ leave the block from its first / last visual row, keeping the
        // caret's x. Handle interior rows here too, using the same geometry.
        let Some((galley, galley_pos)) = self.block_galleys.get(&id).cloned() else {
            // Not laid out yet: fall back to the start / end of the text.
            if caret == 0 && self.consume_pub(ctx, Key::ArrowUp, Modifiers::NONE) {
                self.focus_above(index, None);
            } else if caret == text_len && self.consume_pub(ctx, Key::ArrowDown, Modifiers::NONE) {
                self.focus_below(index, None);
            }
            return;
        };
        let cursor = TextEditState::load(ctx, block_te_id(id))
            .and_then(|state| state.cursor.char_range())
            .map_or(CCursor::new(caret), |range| range.primary);
        let row = caret_row(&galley, cursor);
        let x = galley_pos.x + caret_x(&galley, cursor);
        for (key, down) in [(Key::ArrowUp, false), (Key::ArrowDown, true)] {
            if !self.consume_pub(ctx, key, Modifiers::NONE) {
                continue;
            }
            if !down && row == 0 {
                self.focus_above(index, Some(x));
            } else if down && row + 1 >= galley.rows.len() {
                self.focus_below(index, Some(x));
            } else {
                let target_row = if down { row + 1 } else { row - 1 };
                let target = caret_at_row_x(&galley, target_row, x - galley_pos.x);
                let mut cursor = CCursor::new(target);
                cursor.prefer_next_row = caret_row(&galley, cursor) != target_row;
                let mut state = TextEditState::load(ctx, block_te_id(id)).unwrap_or_default();
                state.cursor.set_char_range(Some(CCursorRange::one(cursor)));
                state.store(ctx, block_te_id(id));
            }
            return;
        }
    }

    fn replace_block_text(&mut self, id: u64, range: (usize, usize), replacement: &str) {
        let Some(index) = self.index_of(id) else {
            return;
        };
        let text = &self.page.blocks[index].text;
        let start = range.0.min(range.1).min(text.chars().count());
        let end = range.0.max(range.1).min(text.chars().count());
        let bytes = markdown::char_to_byte(text, start)..markdown::char_to_byte(text, end);
        if text[bytes.clone()] == *replacement {
            return;
        }
        self.begin_change();
        self.page.blocks[index]
            .text
            .replace_range(bytes, replacement);
        self.end_change();
        self.focus_block(id, start + replacement.chars().count());
    }

    fn edit_code_tab(&mut self, id: u64, range: (usize, usize), unindent: bool) {
        let Some(index) = self.index_of(id) else {
            return;
        };
        let (range, replacement) = code_tab_edit(&self.page.blocks[index].text, range, unindent);
        self.replace_block_text(id, range, replacement);
    }

    fn inline_toggle(&mut self, marker: &str, id: u64, sel: (usize, usize)) {
        let Some(index) = self.index_of(id) else {
            return;
        };
        let text = self.page.blocks[index].text.clone();
        let chars = text.chars().count();
        let a = sel.0.min(sel.1).min(chars);
        let b = sel.0.max(sel.1).min(chars);
        let (new_text, new_sel) = markdown::toggle_wrap(&text, (a, b), marker);
        if new_text == text {
            return;
        }
        self.begin_change();
        self.page.blocks[index].text = new_text;
        self.end_change();
        self.pending = Some(PendingFocus {
            target: Focus::Block(id),
            range: Some(new_sel),
            select_all: false,
        });
    }

    fn insert_link(&mut self, id: u64, sel: (usize, usize)) {
        let Some(index) = self.index_of(id) else {
            return;
        };
        let text = self.page.blocks[index].text.clone();
        let (new_text, new_sel) = markdown::wrap_link(&text, sel, "https://");
        self.begin_change();
        self.page.blocks[index].text = new_text;
        self.end_change();
        self.pending = Some(PendingFocus {
            target: Focus::Block(id),
            range: Some(new_sel),
            select_all: false,
        });
    }

    /// Enter: the text before the selection stays, the text after it moves
    /// to a new block below. Lists continue the list; anything else (headings
    /// included) continues as a paragraph at the same indent.
    fn split_block(&mut self, id: u64, (start, end): (usize, usize)) {
        let Some(index) = self.index_of(id) else {
            return;
        };
        let kind = self.page.blocks[index].kind;
        let indent = self.page.blocks[index].indent;
        let text = self.page.blocks[index].text.clone();
        let chars = text.chars().count();
        let left = text[..markdown::char_to_byte(&text, start.min(end).min(chars))].to_owned();
        let right = text[markdown::char_to_byte(&text, start.max(end).min(chars))..].to_owned();

        let new_kind = if kind.is_list() {
            kind
        } else {
            BlockKind::Paragraph
        };

        self.focus_block(id, start.min(end).min(chars));
        self.pending.as_mut().unwrap().range = Some((start.min(chars), end.min(chars)));
        self.begin_change();
        self.page.blocks[index].text = left;
        let new_id = self.ids.next();
        let mut block = crate::model::Block::new(new_id, new_kind);
        block.text = right;
        block.indent = indent;
        block.checked = false;
        self.page.blocks.insert(index + 1, block);
        self.focus = Focus::Block(new_id);
        self.pending = Some(PendingFocus {
            target: Focus::Block(new_id),
            range: Some((0, 0)),
            select_all: false,
        });
        self.scroll_to = Some(new_id);
        self.end_change();
    }

    /// Enter at the very start of a non-empty block: Notion pushes the block
    /// down, leaving an empty one above, and the caret stays with the text.
    fn insert_block_above(&mut self, id: u64) {
        let Some(index) = self.index_of(id) else {
            return;
        };
        let kind = self.page.blocks[index].kind;
        let new_kind = if kind.is_list() {
            kind
        } else {
            BlockKind::Paragraph
        };
        self.begin_change();
        let mut block = crate::model::Block::new(self.ids.next(), new_kind);
        block.indent = self.page.blocks[index].indent;
        self.page.blocks.insert(index, block);
        self.end_change();
        self.focus = Focus::Block(id);
        self.pending = Some(PendingFocus {
            target: Focus::Block(id),
            range: Some((0, 0)),
            select_all: false,
        });
        self.scroll_to = Some(id);
    }

    /// Reuse the trailing empty block regardless of its type.
    fn trailing_empty_block(&mut self) -> u64 {
        if let Some(last) = self.page.blocks.last()
            && last.text.is_empty()
        {
            return last.id;
        }
        let id = self.ids.next();
        self.begin_change();
        self.page
            .blocks
            .push(crate::model::Block::new(id, BlockKind::Paragraph));
        self.end_change();
        id
    }

    fn backspace_block(&mut self, id: u64) {
        let Some(index) = self.index_of(id) else {
            return;
        };
        self.focus_block(id, 0);
        if self.page.blocks[index].text.is_empty() {
            if index > 0 {
                let previous = &self.page.blocks[index - 1];
                let (target, caret) = (previous.id, previous.text.chars().count());
                self.begin_change();
                self.page.blocks.remove(index);
                self.focus_block(target, caret);
                self.end_change();
            }
            return;
        }
        let indent = self.page.blocks[index].indent;
        let kind = self.page.blocks[index].kind;

        // Notion's order: outdent, then drop the block type, then merge.
        if indent > 0 {
            self.adjust_indent(id, -1);
            return;
        }
        if kind != BlockKind::Paragraph {
            // A code block with content keeps its type (its text is not
            // prose that should flow into the previous block).
            if kind == BlockKind::Code && !self.page.blocks[index].text.is_empty() {
                return;
            }
            self.transform_block(id, BlockKind::Paragraph);
            return;
        }
        if index == 0 {
            return;
        }

        let previous = &self.page.blocks[index - 1];
        let previous_kind = previous.kind;
        let previous_len = previous.text.chars().count();
        let current_text = self.page.blocks[index].text.clone();

        if previous_kind == BlockKind::Divider || previous_kind == BlockKind::Image {
            self.begin_change();
            self.page.blocks.remove(index - 1);
            let new_index = index - 1;
            let target = self.page.blocks[new_index].id;
            self.focus = Focus::Block(target);
            self.pending = Some(PendingFocus {
                target: Focus::Block(target),
                range: Some((0, 0)),
                select_all: false,
            });
            self.end_change();
            return;
        }

        self.begin_change();
        {
            let previous = &mut self.page.blocks[index - 1];
            if !previous.text.is_empty()
                && !current_text.is_empty()
                && previous_kind == BlockKind::Code
            {
                previous.text.push('\n');
            }
            previous.text.push_str(&current_text);
        }
        self.page.blocks.remove(index);
        let target = self.page.blocks[index - 1].id;
        self.focus = Focus::Block(target);
        self.pending = Some(PendingFocus {
            target: Focus::Block(target),
            range: Some((previous_len, previous_len)),
            select_all: false,
        });
        self.end_change();
    }

    fn delete_merge_forward(&mut self, id: u64) {
        let Some(index) = self.index_of(id) else {
            return;
        };
        if index + 1 >= self.page.blocks.len() {
            return;
        }
        if self.page.blocks[index].text.is_empty() {
            let target = self.page.blocks[index + 1].id;
            self.begin_change();
            self.page.blocks.remove(index);
            self.end_change();
            self.focus_block(target, 0);
            return;
        }
        let next_kind = self.page.blocks[index + 1].kind;
        let next_text = self.page.blocks[index + 1].text.clone();
        // The caret stays at the seam, where the removed break was.
        let caret = self.page.blocks[index].text.chars().count();
        self.begin_change();
        if next_kind == BlockKind::Divider || next_kind == BlockKind::Image {
            self.page.blocks.remove(index + 1);
        } else {
            if !self.page.blocks[index].text.is_empty()
                && !next_text.is_empty()
                && self.page.blocks[index].kind == BlockKind::Code
            {
                self.page.blocks[index].text.push('\n');
            }
            self.page.blocks[index].text.push_str(&next_text);
            self.page.blocks.remove(index + 1);
        }
        self.end_change();
        self.pending = Some(PendingFocus {
            target: Focus::Block(id),
            range: Some((caret, caret)),
            select_all: false,
        });
    }

    fn block_context_menu(
        &mut self,
        ui: &Ui,
        response: &egui::Response,
        id: u64,
        actions: &mut Vec<Action>,
    ) {
        if response.secondary_clicked() {
            if !self.index_of(id).is_some_and(|i| self.block_selected(i)) {
                self.start_block_selection(ui.ctx(), id);
            }
            self.slash = None;
        }
        let p = self.palette;
        let mut chosen = None;
        egui::Popup::context_menu(response)
            .frame(widgets::popup_frame(&p))
            .show(|ui| {
                ui.set_width(240.0);
                for (label, action) in [
                    ("Recortar", BlockContextAction::Cut),
                    ("Copiar", BlockContextAction::Copy),
                    ("Colar", BlockContextAction::Paste),
                ] {
                    if widgets::menu_row(ui, label, None, false, false, &p).clicked() {
                        chosen = Some(action);
                    }
                }
                ui.separator();
                for (label, action) in [
                    ("Duplicar", BlockContextAction::Duplicate),
                    ("Excluir", BlockContextAction::Delete),
                ] {
                    if widgets::menu_row(ui, label, None, label == "Excluir", false, &p).clicked() {
                        chosen = Some(action);
                    }
                }
                ui.separator();
                let common = self.block_selection_range().and_then(|(lo, hi)| {
                    let kind = self.page.blocks[lo].kind;
                    self.page.blocks[lo..=hi]
                        .iter()
                        .all(|b| b.kind == kind)
                        .then_some(kind)
                });
                ui.menu_button("Transformar em", |ui| {
                    ui.set_width(240.0);
                    for kind in BlockKind::ALL {
                        if widgets::menu_row(
                            ui,
                            &format!(
                                "{}{}",
                                if common == Some(kind) { "● " } else { "" },
                                kind.label()
                            ),
                            None,
                            false,
                            common == Some(kind),
                            &p,
                        )
                        .clicked()
                        {
                            chosen = Some(BlockContextAction::Transform(kind));
                        }
                    }
                    if chosen.is_some() {
                        ui.close();
                    }
                });
                ui.separator();
                for (label, delta) in [("Mover para cima", -1), ("Mover para baixo", 1)] {
                    if widgets::menu_row(ui, label, None, false, false, &p).clicked() {
                        chosen = Some(BlockContextAction::Move(delta));
                    }
                }
                if chosen.is_some() {
                    ui.close();
                }
            });
        if let Some(action) = chosen {
            actions.push(Action::BlockContext(action));
        }
    }

    pub fn apply_block_context(&mut self, action: BlockContextAction, ctx: &egui::Context) {
        let Some((lo, hi)) = self.block_selection_range() else {
            return;
        };
        match action {
            BlockContextAction::Copy | BlockContextAction::Cut => {
                ctx.copy_text(markdown::to_markdown(&self.page.blocks[lo..=hi]));
                if matches!(action, BlockContextAction::Cut) {
                    self.delete_block_selection();
                }
            }
            BlockContextAction::Paste => ctx.send_viewport_cmd(egui::ViewportCommand::RequestPaste),
            BlockContextAction::Delete => self.delete_block_selection(),
            BlockContextAction::Transform(kind) => self.transform_selection(kind),
            BlockContextAction::Duplicate => {
                self.begin_change();
                let mut blocks = self.page.blocks[lo..=hi].to_vec();
                for block in &mut blocks {
                    block.id = self.ids.next();
                }
                self.page.blocks.splice(hi + 1..hi + 1, blocks);
                self.end_change();
            }
            BlockContextAction::Move(delta) => {
                if delta < 0 && lo > 0 {
                    self.begin_change();
                    self.page.blocks[lo - 1..=hi].rotate_left(1);
                    self.end_change();
                } else if delta > 0 && hi + 1 < self.page.blocks.len() {
                    self.begin_change();
                    self.page.blocks[lo..=hi + 1].rotate_right(1);
                    self.end_change();
                }
            }
        }
        if let Some((anchor, _)) = self.block_selection {
            self.restore_selection_focus(anchor);
        }
    }

    fn duplicate_range(&mut self, lo: usize, hi: usize) {
        self.begin_change();
        let mut copies = self.page.blocks[lo..=hi].to_vec();
        for block in &mut copies {
            block.id = self.ids.next();
        }
        let last = copies.last().unwrap();
        let (id, caret) = (last.id, last.text.chars().count());
        self.page.blocks.splice(hi + 1..hi + 1, copies);
        self.block_selection = None;
        self.focus_block(id, caret);
        self.end_change();
    }

    fn restore_selection_focus(&mut self, id: u64) {
        let (a, b) = self.cursors.get(&id).copied().unwrap_or((0, 0));
        self.focus = Focus::Block(id);
        self.pending = Some(PendingFocus {
            target: Focus::Block(id),
            range: Some((a, b)),
            select_all: false,
        });
    }

    pub fn paste_block_selection(&mut self, text: &str) {
        let Some((lo, hi)) = self.block_selection_range() else {
            return;
        };
        let drafts = markdown::parse_blocks(text, true);
        if drafts.is_empty() {
            return;
        }
        self.begin_change();
        let blocks: Vec<_> = drafts
            .into_iter()
            .map(|draft| draft.into_block(self.ids.next()))
            .collect();
        let last = blocks.last().unwrap();
        let (id, caret) = (last.id, last.text.chars().count());
        self.page.blocks.splice(lo..=hi, blocks);
        self.block_selection = None;
        self.end_change();
        self.focus_block(id, caret);
    }

    fn transform_selection(&mut self, kind: BlockKind) {
        let Some((lo, hi)) = self.block_selection_range() else {
            return;
        };
        if !self.transform_range(lo, hi, kind) {
            return;
        }
        if let Some((anchor, _)) = self.block_selection {
            self.restore_selection_focus(anchor);
        }
    }

    /// One undo step turning the text blocks in `lo..=hi` into `kind`.
    fn transform_range(&mut self, lo: usize, hi: usize, kind: BlockKind) -> bool {
        if !self.page.blocks[lo..=hi]
            .iter()
            .any(|b| b.kind.accepts_text() && (b.kind != kind || kind == BlockKind::Todo))
        {
            return false;
        }
        self.begin_change();
        for block in &mut self.page.blocks[lo..=hi] {
            if !block.kind.accepts_text() {
                continue;
            }
            block.kind = kind;
            if kind == BlockKind::Divider {
                block.text.clear();
            }
            if kind == BlockKind::Todo {
                block.checked = false;
            }
            if kind == BlockKind::Callout && block.emoji.is_empty() {
                block.emoji = "💡".to_owned();
            }
            if !kind.is_list() {
                block.indent = 0;
            }
        }
        self.end_change();
        true
    }

    fn transform_block(&mut self, id: u64, kind: BlockKind) {
        let Some(index) = self.index_of(id) else {
            return;
        };
        let current = self.page.blocks[index].kind;
        if current == kind || current == BlockKind::Image {
            return;
        }
        self.begin_change();
        let block = &mut self.page.blocks[index];
        block.kind = kind;
        if kind == BlockKind::Divider {
            block.text.clear();
        }
        if kind == BlockKind::Todo {
            block.checked = false;
        }
        if kind == BlockKind::Callout && block.emoji.is_empty() {
            block.emoji = "💡".to_owned();
        }
        if !kind.is_list() {
            block.indent = 0;
        }
        // Keep the caret where it was (Backspace at the start stays at 0).
        let chars = block.text.chars().count();
        let (a, b) = self.cursors.get(&id).copied().unwrap_or((chars, chars));
        self.end_change();
        self.pending = Some(PendingFocus {
            target: Focus::Block(id),
            range: Some((a.min(chars), b.min(chars))),
            select_all: false,
        });
    }

    fn adjust_indent(&mut self, id: u64, delta: i32) {
        let Some(index) = self.index_of(id) else {
            return;
        };
        let current = self.page.blocks[index].indent as i32;
        let next = (current + delta).clamp(0, 6) as u8;
        if next == self.page.blocks[index].indent {
            return;
        }
        let sel = self.cursors.get(&id).copied().unwrap_or((0, 0));
        self.begin_change();
        self.page.blocks[index].indent = next;
        self.end_change();
        self.pending = Some(PendingFocus {
            target: Focus::Block(id),
            range: Some(sel),
            select_all: false,
        });
    }

    fn move_block(&mut self, id: u64, delta: i32) {
        let Some(index) = self.index_of(id) else {
            return;
        };
        let target = index as i32 + delta;
        if target < 0 || target as usize >= self.page.blocks.len() {
            return;
        }
        let sel = self.cursors.get(&id).copied().unwrap_or((0, 0));
        self.begin_change();
        let block = self.page.blocks.remove(index);
        self.page.blocks.insert(target as usize, block);
        self.end_change();
        self.pending = Some(PendingFocus {
            target: Focus::Block(id),
            range: Some(sel),
            select_all: false,
        });
        self.scroll_to = Some(id);
    }

    // -----------------------------------------------------------------------
    // Block selection (Shift+↑/↓)
    // -----------------------------------------------------------------------

    /// Collapse both the persistent TextEdit cursor and our cached range.
    fn clear_block_text_selection(&mut self, ctx: &egui::Context, id: u64) {
        let mut state = TextEditState::load(ctx, block_te_id(id)).unwrap_or_default();
        state
            .cursor
            .set_char_range(Some(CCursorRange::one(CCursor::new(0))));
        state.store(ctx, block_te_id(id));
        self.cursors.insert(id, (0, 0));
    }

    fn point_in_text(&self, pos: egui::Pos2, dragging: bool) -> Option<(usize, usize)> {
        let index = pick_text_block(
            self.page
                .blocks
                .iter()
                .enumerate()
                .filter_map(|(i, b)| self.block_rects.get(&b.id).map(|r| (i, *r))),
            pos,
            dragging,
            DRAG_HIT_TOLERANCE * self.zoom,
        )?;
        let block = &self.page.blocks[index];
        // Non-text blocks have a row rect but no galley; their only valid
        // text endpoint is offset zero.
        let offset = self.block_galleys.get(&block.id).map_or(0, |(g, origin)| {
            g.cursor_from_pos(pos - *origin)
                .index
                .0
                .min(block.text.chars().count())
        });
        Some((index, offset))
    }

    /// Keyboard/programmatic span activation: keeps the head on screen.
    fn activate_span(&mut self, ctx: &egui::Context, span: TextSpan) {
        // A stale flag (release lost outside the window) must not disable
        // keyboard scrolling, so also require the button to be held.
        let dragging = self.text_dragging && ctx.input(|i| i.pointer.primary_down());
        let scroll = span_should_scroll(dragging);
        self.set_span(ctx, span, scroll);
    }

    /// Pointer span activation. The head is under the pointer, so it is
    /// already visible; scrolling here would move the block geometry under
    /// the pointer and feed back into the next hit-test (#88).
    fn activate_span_pointer(&mut self, ctx: &egui::Context, span: TextSpan) {
        self.set_span(ctx, span, false);
    }

    fn set_span(&mut self, ctx: &egui::Context, span: TextSpan, scroll: bool) {
        self.block_selection = None;
        self.text_span = Some(span);
        self.text_anchor = Some(span.anchor);
        self.pending = None;
        self.slash = None;
        for block in &self.page.blocks {
            ctx.memory_mut(|m| m.surrender_focus(block_te_id(block.id)));
        }
        self.focus = Focus::None;
        if scroll {
            self.scroll_to = self.page.blocks.get(span.head.0).map(|b| b.id);
        }
    }

    fn span_pointer(&mut self, ctx: &egui::Context) {
        let (press, down, released, pos) = ctx.input(|i| {
            (
                i.events.iter().find_map(|event| match event {
                    egui::Event::PointerButton {
                        pos,
                        button: egui::PointerButton::Primary,
                        pressed: true,
                        modifiers,
                    } => Some((*pos, modifiers.shift)),
                    _ => None,
                }),
                i.pointer.primary_down(),
                i.pointer.primary_released(),
                i.pointer.interact_pos(),
            )
        });
        // A press and movement can arrive in the same frame. The anchor must
        // use the button event position, not the final pointer position.
        if let Some((press_pos, shift)) = press {
            self.text_dragging = false;
            self.native_drag_origin = None;
            if let Some(point) = self.point_in_text(press_pos, false) {
                if shift {
                    let anchor = self
                        .text_span
                        .map(|s| s.anchor)
                        // The previous press owns the anchor; native widget
                        // state may contain a different (or stale) range.
                        .or(self.text_anchor)
                        .or_else(|| match self.focus {
                            Focus::Block(id) => self
                                .index_of(id)
                                .zip(self.cursor_range_for(ctx, id).map(|r| r.1)),
                            _ => None,
                        })
                        .unwrap_or(point);
                    self.activate_span_pointer(
                        ctx,
                        TextSpan {
                            anchor,
                            head: point,
                        },
                    );
                    self.text_dragging = true;
                } else {
                    self.text_span = None;
                    self.text_anchor = Some(point);
                    self.native_drag_origin = Some(point);
                }
            } else {
                self.text_span = None;
                self.text_anchor = None;
            }
        }
        // TextEdit owns the entire gesture until the pointer leaves its block.
        // In particular, wrapped vertical drags must keep their native cursor
        // range, focus, clipboard handling, and selection painting.
        let left_origin = self.native_drag_origin.is_some_and(|(index, _)| {
            self.page.blocks.get(index).is_some_and(|block| {
                self.block_rects
                    .get(&block.id)
                    .is_some_and(|rect| pos.is_some_and(|point| !rect.contains(point)))
            })
        });
        if (down || released) && (self.text_dragging || left_origin) {
            // Outside the visible editor (toolbar, title, window edge) or
            // between distant blocks there is no head: keep the current one.
            let viewport = ctx.data(|d| d.get_temp::<Rect>(editor_viewport_id()));
            let head = pos
                .filter(|p| viewport.is_none_or(|v| v.y_range().contains(p.y)))
                .and_then(|p| self.point_in_text(p, true));
            if let Some((anchor, head)) = self.text_anchor.zip(head)
                && (anchor != head || self.text_dragging)
            {
                self.text_dragging = true;
                self.activate_span_pointer(ctx, TextSpan { anchor, head });
            }
        }
        if self.text_dragging {
            ctx.input_mut(|i| {
                i.events.retain(|e| {
                    !matches!(
                        e,
                        egui::Event::PointerButton {
                            button: egui::PointerButton::Primary,
                            ..
                        } | egui::Event::PointerMoved(_)
                    )
                })
            });
        }
        if released {
            self.text_dragging = false;
            self.native_drag_origin = None;
        }
    }

    fn replace_span(&mut self, replacement: &str) {
        let Some(span) = self.text_span.take() else {
            return;
        };
        let ((lo, a), (hi, b)) = span.ordered();
        if hi >= self.page.blocks.len() {
            return;
        }
        self.begin_change();
        let first = self.page.blocks[lo].clone();
        let last = self.page.blocks[hi].clone();
        let prefix = &first.text[..markdown::char_to_byte(&first.text, a)];
        let suffix = &last.text[markdown::char_to_byte(&last.text, b)..];
        let mut merged = first.clone();
        if !merged.kind.accepts_text() {
            merged.kind = BlockKind::Paragraph;
        }
        merged.text = format!("{prefix}{replacement}{suffix}");
        let caret = prefix.chars().count() + replacement.chars().count();
        // Different textual kinds retain their respective formatting at the seam.
        if lo != hi && first.kind != last.kind && last.kind.accepts_text() && !suffix.is_empty() {
            merged.text = format!("{prefix}{replacement}");
            let mut tail = last.clone();
            tail.text = suffix.to_owned();
            self.page.blocks.splice(lo..=hi, [merged, tail]);
        } else {
            self.page.blocks.splice(lo..=hi, [merged]);
        }
        self.text_anchor = None;
        self.end_change();
        self.focus_block(first.id, caret);
    }

    fn span_keys(&mut self, ctx: &egui::Context) -> bool {
        let Some(span) = self.text_span else {
            return false;
        };
        let ((lo, a), (hi, b)) = span.ordered();
        if hi >= self.page.blocks.len() {
            self.text_span = None;
            return false;
        }
        if self.consume_pub(ctx, Key::Escape, Modifiers::NONE) {
            // Collapse at the document-order end, including for a reverse drag.
            self.text_span = None;
            self.text_anchor = Some((hi, b));
            self.focus_block(self.page.blocks[hi].id, b);
            return true;
        }
        let copy = take_event(ctx, |e| matches!(e, egui::Event::Copy))
            || self.consume_pub(ctx, Key::C, Modifiers::COMMAND);
        let cut = take_event(ctx, |e| matches!(e, egui::Event::Cut))
            || self.consume_pub(ctx, Key::X, Modifiers::COMMAND);
        if copy || cut {
            let mut blocks = self.page.blocks[lo..=hi].to_vec();
            let end = markdown::char_to_byte(&blocks[hi - lo].text, b);
            blocks[hi - lo].text.truncate(end);
            let start = markdown::char_to_byte(&blocks[0].text, a);
            blocks[0].text.drain(..start);
            let markdown = markdown::to_markdown(&blocks);
            self.copy_rich_text(ctx, &markdown);
            if cut {
                self.replace_span("");
            }
            return true;
        }
        if let Some(action) = consume_inline_format_action(ctx) {
            if !self.format_selection(ctx).is_empty() {
                self.apply_format_bar(ctx, action);
            }
            return true;
        }
        if self.consume_pub(ctx, Key::Backspace, Modifiers::NONE)
            || self.consume_pub(ctx, Key::Delete, Modifiers::NONE)
        {
            self.replace_span("");
            return true;
        }
        let mut replacement = String::new();
        let mut typed = false;
        ctx.input_mut(|i| {
            i.events.retain(|e| {
                if let egui::Event::Text(text) | egui::Event::Paste(text) = e {
                    replacement.push_str(text);
                    typed = true;
                    false
                } else {
                    true
                }
            })
        });
        if typed {
            self.replace_span(&replacement);
            return true;
        }
        for (key, forward) in [(Key::ArrowRight, true), (Key::ArrowLeft, false)] {
            if self.consume_pub(ctx, key, Modifiers::SHIFT) {
                let (mut index, mut offset) = span.head;
                let len = self.page.blocks[index].text.chars().count();
                if forward {
                    if offset < len {
                        offset += 1;
                    } else if index + 1 < self.page.blocks.len() {
                        index += 1;
                        offset = 0;
                    }
                } else if offset > 0 {
                    offset -= 1;
                } else if index > 0 {
                    index -= 1;
                    offset = self.page.blocks[index].text.chars().count();
                }
                self.activate_span(
                    ctx,
                    TextSpan {
                        head: (index, offset),
                        ..span
                    },
                );
                return true;
            }
        }
        for (key, down) in [(Key::ArrowUp, false), (Key::ArrowDown, true)] {
            if self.consume_pub(ctx, key, Modifiers::SHIFT) {
                let (mut index, offset) = span.head;
                let mut target = offset;
                if let Some((g, origin)) = self.block_galleys.get(&self.page.blocks[index].id) {
                    let cursor = CCursor::new(offset);
                    let row = caret_row(g, cursor);
                    let x = origin.x + caret_x(g, cursor);
                    if down && row + 1 < g.rows.len() {
                        target = caret_at_row_x(g, row + 1, x - origin.x);
                    } else if !down && row > 0 {
                        target = caret_at_row_x(g, row - 1, x - origin.x);
                    } else if (down && index + 1 < self.page.blocks.len()) || (!down && index > 0) {
                        index = if down { index + 1 } else { index - 1 };
                        target = self.block_galleys.get(&self.page.blocks[index].id).map_or(
                            0,
                            |(g, origin)| {
                                caret_at_row_x(
                                    g,
                                    if down {
                                        0
                                    } else {
                                        g.rows.len().saturating_sub(1)
                                    },
                                    x - origin.x,
                                )
                            },
                        );
                    }
                }
                self.activate_span(
                    ctx,
                    TextSpan {
                        head: (index, target),
                        ..span
                    },
                );
                return true;
            }
        }
        true
    }

    fn paint_span(
        &self,
        ui: &Ui,
        index: usize,
        left: f32,
        width: f32,
        rect: Rect,
        shape: egui::layers::ShapeIdx,
    ) {
        let Some(span) = self.text_span else {
            return;
        };
        let ((lo, a), (hi, b)) = span.ordered();
        if index < lo || index > hi {
            return;
        }
        let color = self.palette.selection;
        if index > lo && index < hi || !self.page.blocks[index].kind.accepts_text() {
            ui.painter().set(
                shape,
                Shape::rect_filled(
                    Rect::from_min_size(pos2(left, rect.top()), vec2(width, rect.height())),
                    4,
                    color,
                ),
            );
            return;
        }
        let Some((g, origin)) = self.block_galleys.get(&self.page.blocks[index].id) else {
            return;
        };
        let start = if index == lo { a } else { 0 };
        let end = if index == hi {
            b
        } else {
            self.page.blocks[index].text.chars().count()
        };
        let mut shapes = Vec::new();
        for col in start..end {
            let cursor = g.pos_from_cursor(CCursor::new(col));
            let next = g.pos_from_cursor(CCursor::new(col + 1));
            let right = if next.top() == cursor.top() {
                next.left()
            } else {
                g.size().x
            };
            let r = Rect::from_min_max(
                cursor.min + origin.to_vec2(),
                pos2(right.max(cursor.left() + 2.0), cursor.bottom()) + origin.to_vec2(),
            );
            shapes.push(Shape::rect_filled(r, 0, color));
        }
        if span.head.0 == index {
            let caret = g.pos_from_cursor(CCursor::new(span.head.1));
            shapes.push(Shape::line_segment(
                [
                    caret.min + origin.to_vec2(),
                    caret.left_bottom() + origin.to_vec2(),
                ],
                Stroke::new(1.0, self.palette.text),
            ));
        }
        ui.painter().set(shape, Shape::Vec(shapes));
    }

    fn start_block_selection(&mut self, ctx: &egui::Context, id: u64) {
        // The text field lets go of the keyboard so typing does not edit a
        // block while several are selected.
        self.clear_block_text_selection(ctx, id);
        ctx.memory_mut(|memory| memory.surrender_focus(block_te_id(id)));
        self.focus = Focus::None;
        self.pending = None;
        self.slash = None;
        self.text_span = None;
        self.text_anchor = None;
        self.block_selection = Some((id, id));
    }

    /// Index range (inclusive) of the selected blocks, if the selection is
    /// still valid for the current page.
    pub fn block_selection_range(&self) -> Option<(usize, usize)> {
        let (anchor, extent) = self.block_selection?;
        let a = self.index_of(anchor)?;
        let b = self.index_of(extent)?;
        Some((a.min(b), a.max(b)))
    }

    fn block_selected(&self, index: usize) -> bool {
        self.block_selection_range()
            .is_some_and(|(lo, hi)| lo <= index && index <= hi)
    }

    /// Keys while blocks are selected. Returns true when the key was handled.
    fn selection_keys(&mut self, ctx: &egui::Context) -> bool {
        let Some((anchor, extent)) = self.block_selection else {
            return false;
        };
        let Some(extent_index) = self.index_of(extent) else {
            self.block_selection = None;
            return false;
        };
        if self.index_of(anchor).is_none() {
            self.block_selection = None;
            return false;
        }
        if let Some(action) = consume_inline_format_action(ctx) {
            if !self.format_selection(ctx).is_empty() {
                self.apply_format_bar(ctx, action);
            }
            return true;
        }
        let mut replacement = String::new();
        let mut typed = false;
        ctx.input_mut(|input| {
            input.events.retain(|event| {
                if let egui::Event::Text(text) | egui::Event::Paste(text) = event {
                    replacement.push_str(text);
                    typed = true;
                    false
                } else {
                    true
                }
            })
        });
        if typed {
            let (lo, hi) = self.block_selection_range().unwrap();
            self.block_selection = None;
            self.begin_change();
            let id = self.ids.next();
            let mut block = crate::model::Block::new(id, BlockKind::Paragraph);
            block.text = replacement;
            let caret = block.text.chars().count();
            self.page.blocks.splice(lo..=hi, [block]);
            self.end_change();
            self.focus_block(id, caret);
            return true;
        }
        let extent_kind = self.page.blocks[extent_index].kind;
        if self.consume_pub(ctx, Key::A, Modifiers::COMMAND) {
            self.select_all_text(ctx);
            return true;
        }

        for (key, kind) in [
            (Key::Num1, BlockKind::Heading1),
            (Key::Num2, BlockKind::Heading2),
            (Key::Num3, BlockKind::Heading3),
            (Key::Num0, BlockKind::Paragraph),
        ] {
            if self.consume_pub(ctx, key, Modifiers::COMMAND | Modifiers::ALT) {
                self.transform_selection(kind);
                return true;
            }
        }

        // Escape edits the last selected block; Enter edits the moving end.
        if self.consume_pub(ctx, Key::Escape, Modifiers::NONE) {
            self.block_selection = None;
            self.clear_block_text_selection(ctx, anchor);
            self.clear_block_text_selection(ctx, extent);
            let last = &self.page.blocks[self.index_of(anchor).unwrap().max(extent_index)];
            self.focus_block(last.id, last.text.chars().count());
            return true;
        }
        if self.consume_pub(ctx, Key::Enter, Modifiers::NONE) {
            self.block_selection = None;
            if extent_kind.accepts_text() {
                let length = self.page.blocks[extent_index].text.chars().count();
                self.focus_block(extent, length);
            }
            return true;
        }
        if self.consume_pub(ctx, Key::Backspace, Modifiers::NONE)
            || self.consume_pub(ctx, Key::Delete, Modifiers::NONE)
        {
            self.delete_block_selection();
            return true;
        }
        // egui-winit turns Ctrl+C / Ctrl+X into `Event::Copy` / `Event::Cut`.
        let copy = take_event(ctx, |event| matches!(event, egui::Event::Copy))
            || self.consume_pub(ctx, Key::C, Modifiers::COMMAND);
        let cut = !copy
            && (take_event(ctx, |event| matches!(event, egui::Event::Cut))
                || self.consume_pub(ctx, Key::X, Modifiers::COMMAND));
        if copy || cut {
            if let Some((lo, hi)) = self.block_selection_range() {
                ctx.copy_text(markdown::to_markdown(&self.page.blocks[lo..=hi]));
            }
            if cut {
                self.delete_block_selection();
            }
            return true;
        }
        for (key, delta) in [(Key::ArrowUp, -1i32), (Key::ArrowDown, 1)] {
            let shift = self.consume_pub(ctx, key, Modifiers::SHIFT);
            if !shift && !self.consume_pub(ctx, key, Modifiers::NONE) {
                continue;
            }
            let next =
                (extent_index as i32 + delta).clamp(0, self.page.blocks.len() as i32 - 1) as usize;
            let next_id = self.page.blocks[next].id;
            // Shift extends the selection; a plain arrow moves it.
            let new_anchor = if shift { anchor } else { next_id };
            self.block_selection = Some((new_anchor, next_id));
            self.scroll_to = Some(next_id);
            return true;
        }
        false
    }

    fn delete_block_selection(&mut self) {
        let Some((lo, hi)) = self.block_selection_range() else {
            self.block_selection = None;
            return;
        };
        self.block_selection = None;
        self.begin_change();
        self.page.blocks.drain(lo..=hi);
        if self.page.blocks.is_empty() {
            self.page.blocks.push(crate::model::Block::new(
                self.ids.next(),
                BlockKind::Paragraph,
            ));
        }
        self.end_change();

        // Caret at the end of the block above the hole, else at the start of
        // the block below it.
        let above = lo
            .checked_sub(1)
            .filter(|i| self.page.blocks[*i].kind.accepts_text())
            .map(|i| (i, self.page.blocks[i].text.chars().count()));
        let below = (lo < self.page.blocks.len() && self.page.blocks[lo].kind.accepts_text())
            .then_some((lo, 0));
        if let Some((index, caret)) = above.or(below) {
            let id = self.page.blocks[index].id;
            self.focus = Focus::Block(id);
            self.pending = Some(PendingFocus {
                target: Focus::Block(id),
                range: Some((caret, caret)),
                select_all: false,
            });
            self.scroll_to = Some(id);
        }
    }

    fn cursor_range_for(&self, ctx: &egui::Context, id: u64) -> Option<(usize, usize)> {
        let te_id = Id::unique(("simion-block", id));
        let state = TextEditState::load(ctx, te_id)?;
        let range = state.cursor.char_range()?;
        let a = range.primary.index.0;
        let b = range.secondary.index.0;
        Some((a.min(b), a.max(b)))
    }

    pub fn consume_pub(&self, ctx: &egui::Context, key: Key, modifiers: Modifiers) -> bool {
        self.consume_key(ctx, key, modifiers)
    }
}

fn block_te_id(id: u64) -> Id {
    Id::unique(("simion-block", id))
}

fn title_te_id(page_id: i64) -> Id {
    Id::unique(("simion-title", page_id))
}

/// Removes the first input event matching `wanted`.
fn take_event(ctx: &egui::Context, wanted: impl Fn(&egui::Event) -> bool) -> bool {
    ctx.input_mut(|input| {
        let position = input.events.iter().position(wanted);
        position.is_some_and(|position| {
            input.events.remove(position);
            true
        })
    })
}

const INLINE_FORMAT_MARKERS: [&str; 4] = ["**", "*", "~~", "`"];

/// Matches an inline formatting shortcut when Command/Ctrl and the expected
/// Shift state are present, ignoring Alt (ABNT2 AltGr arrives as Ctrl+Alt).
fn inline_shortcut_matches(modifiers: Modifiers, shift: bool) -> bool {
    (modifiers.command || modifiers.ctrl) && modifiers.shift == shift
}

/// Consumes one of the 5 inline formatting shortcuts (Ctrl+B/I/E, Ctrl+Shift+S/K)
/// and returns its `apply_format_bar` action index.
fn consume_inline_format_action(ctx: &egui::Context) -> Option<usize> {
    const SHORTCUTS: [(Key, bool, usize); 5] = [
        (Key::B, false, 0),
        (Key::I, false, 1),
        (Key::S, true, 2),
        (Key::E, false, 3),
        (Key::K, true, 4),
    ];
    ctx.input_mut(|input| {
        let found = input.events.iter().enumerate().find_map(|(pos, event)| {
            let egui::Event::Key {
                key,
                pressed: true,
                modifiers,
                ..
            } = event
            else {
                return None;
            };
            SHORTCUTS.iter().find_map(|&(wanted, shift, action)| {
                (*key == wanted && inline_shortcut_matches(*modifiers, shift)).then_some((
                    pos,
                    action,
                    modifiers.alt,
                ))
            })
        });
        let (pos, action, had_alt) = found?;
        input.events.remove(pos);
        if had_alt {
            // AltGr (Ctrl+Alt on ABNT2) may also emit a composed character.
            input
                .events
                .retain(|event| !matches!(event, egui::Event::Text(_)));
        }
        Some(action)
    })
}

/// `caret` clamped to the text of `galley` (it may come from an older frame).
fn clamp_cursor(galley: &egui::Galley, caret: CCursor) -> CCursor {
    let chars = galley.text().chars().count();
    CCursor {
        prefer_next_row: caret.prefer_next_row,
        ..CCursor::new(caret.index.0.min(chars))
    }
}

/// Visual row of `galley` the caret is on.
fn caret_row(galley: &egui::Galley, caret: CCursor) -> usize {
    let row = galley.layout_from_cursor(clamp_cursor(galley, caret)).row;
    row.min(galley.rows.len().saturating_sub(1))
}

/// x of the caret, relative to the galley.
fn caret_x(galley: &egui::Galley, caret: CCursor) -> f32 {
    galley
        .pos_from_cursor(clamp_cursor(galley, caret))
        .center()
        .x
}

/// Char index closest to `x` (relative to the galley) on visual row `row`.
fn caret_at_row_x(galley: &egui::Galley, row: usize, x: f32) -> usize {
    let Some(placed) = galley
        .rows
        .get(row.min(galley.rows.len().saturating_sub(1)))
    else {
        return 0;
    };
    let start: usize = galley.rows[..row.min(galley.rows.len() - 1)]
        .iter()
        .map(|row| row.char_count_including_newline().0)
        .sum();
    (start + placed.char_at(x - placed.pos.x).0).min(galley.text().chars().count())
}

/// A code Tab edits character offsets, never the block's indentation.
fn code_tab_edit(
    text: &str,
    range: (usize, usize),
    unindent: bool,
) -> ((usize, usize), &'static str) {
    let caret = range.0.max(range.1).min(text.chars().count());
    if !unindent {
        return (range, "  ");
    }
    let byte = markdown::char_to_byte(text, caret);
    let spaces = text[..byte]
        .chars()
        .rev()
        .take(2)
        .take_while(|c| *c == ' ')
        .count();
    ((caret - spaces, caret), "")
}

pub struct BlockOutcome {
    pub span_shape: egui::layers::ShapeIdx,
    pub changed: bool,
    pub focused: bool,
    pub cursor: Option<(usize, usize)>,
    pub rect: Rect,
    pub rows: usize,
    /// The laid-out text and its screen position (none for dividers).
    pub galley: Option<(Arc<egui::Galley>, egui::Pos2)>,
    spell_replacement: Option<((usize, usize), String)>,
}

fn hint_for(kind: BlockKind) -> &'static str {
    match kind {
        BlockKind::Paragraph => "Digite '/' para comandos",
        BlockKind::Heading1 => "Título 1",
        BlockKind::Heading2 => "Título 2",
        BlockKind::Heading3 => "Título 3",
        BlockKind::Bullet | BlockKind::Numbered => "Item",
        BlockKind::Todo => "Tarefa",
        BlockKind::Quote => "Citação",
        BlockKind::Callout => "Destaque",
        BlockKind::Code => "Código",
        BlockKind::Divider => "",
        BlockKind::Image => "",
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum BulletShape {
    FilledCircle { radius: f32 },
    HollowCircle { radius: f32, stroke: f32 },
    FilledSquare { side: f32 },
    Dash { width: f32, thickness: f32 },
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct BulletStyle {
    shape: BulletShape,
    color: Color32,
}

/// Fade factor (`0.0..=1.0`) toward `p.faint` for indentation levels 4+.
fn indent_fade(indent: u8) -> f32 {
    if indent < 4 {
        0.0
    } else {
        ((indent - 3) as f32 / 3.0).min(1.0)
    }
}

/// Pure mapping from list nesting level to bullet shape, zoom-scaled dimensions and palette color.
fn bullet_style(indent: u8, checked: bool, zoom: f32, p: &Palette) -> BulletStyle {
    let shape = match indent % 4 {
        0 => BulletShape::FilledCircle { radius: 3.2 * zoom },
        1 => BulletShape::HollowCircle {
            radius: 3.0 * zoom,
            stroke: 1.2 * zoom,
        },
        2 => BulletShape::FilledSquare { side: 5.4 * zoom },
        _ => BulletShape::Dash {
            width: 6.0 * zoom,
            thickness: 1.2 * zoom,
        },
    };
    let color = if checked {
        p.faint
    } else {
        mix_color(p.text, p.faint, indent_fade(indent))
    };
    BulletStyle { shape, color }
}

fn paint_bullet(painter: &egui::Painter, center: egui::Pos2, style: BulletStyle) {
    match style.shape {
        BulletShape::FilledCircle { radius } => {
            painter.circle_filled(center, radius, style.color);
        }
        BulletShape::HollowCircle { radius, stroke } => {
            painter.circle_stroke(center, radius, Stroke::new(stroke, style.color));
        }
        BulletShape::FilledSquare { side } => {
            let rect = Rect::from_center_size(center, Vec2::splat(side));
            painter.rect_filled(rect, 0, style.color);
        }
        BulletShape::Dash { width, thickness } => {
            let rect = Rect::from_center_size(center, vec2(width, thickness));
            painter.rect_filled(rect, 0, style.color);
        }
    }
}

fn todo_opacity(indent: u8) -> f32 {
    1.0 - indent_fade(indent) * 0.45
}

fn to_roman_lower(mut n: usize) -> String {
    if n == 0 || n >= 4000 {
        return n.to_string();
    }
    const TABLE: &[(usize, &str)] = &[
        (1000, "m"),
        (900, "cm"),
        (500, "d"),
        (400, "cd"),
        (100, "c"),
        (90, "xc"),
        (50, "l"),
        (40, "xl"),
        (10, "x"),
        (9, "ix"),
        (5, "v"),
        (4, "iv"),
        (1, "i"),
    ];
    let mut out = String::new();
    for &(value, symbol) in TABLE {
        while n >= value {
            out.push_str(symbol);
            n -= value;
        }
    }
    out
}

/// Formats a 1-based numbered list item by indent level:
/// `indent % 3 == 0` -> arabic (`1.`), `1` -> lowercase letter (`a.`, wrapping mod 26),
/// `2` -> lowercase roman (`i.`).
fn numbered_marker(number: usize, indent: u8) -> String {
    match indent % 3 {
        0 => format!("{number}."),
        1 => {
            let letter = (b'a' + (number.saturating_sub(1) % 26) as u8) as char;
            format!("{letter}.")
        }
        _ => format!("{}.", to_roman_lower(number)),
    }
}

/// Label for a block's language: the pretty name, or the stored name when the
/// language is unknown (e.g. `mermaid` pasted from Markdown).
pub fn lang_label(lang: &str) -> &str {
    if syntax::normalize(lang) == "plain" && !syntax::canonical(lang).is_empty() {
        lang
    } else {
        syntax::label(lang)
    }
}

/// Code text with one section per highlighted span. Falls back to a single
/// color if the spans do not cover the text exactly.
fn code_job(
    text: &str,
    spans: &[(Range<usize>, Color32)],
    font: FontId,
    color: Color32,
    wrap: f32,
    line_height: f32,
) -> LayoutJob {
    let covers = spans.first().is_some_and(|(range, _)| range.start == 0)
        && spans
            .last()
            .is_some_and(|(range, _)| range.end == text.len())
        && spans
            .windows(2)
            .all(|pair| pair[0].0.end == pair[1].0.start)
        && spans.iter().all(|(range, _)| {
            text.is_char_boundary(range.start) && text.is_char_boundary(range.end)
        });
    if !covers {
        return plain_job(text, font, color, wrap, line_height);
    }
    let mut job = plain_job(text, font, color, wrap, line_height);
    let Some(base) = job.sections.first().map(|section| section.format.clone()) else {
        return job;
    };
    job.sections = spans
        .iter()
        .map(|(range, color)| LayoutSection {
            leading_space: 0.0,
            byte_range: ByteIndex(range.start)..ByteIndex(range.end),
            format: TextFormat {
                color: *color,
                ..base.clone()
            },
        })
        .collect();
    job
}

fn plain_job(text: &str, font: FontId, color: Color32, wrap: f32, line_height: f32) -> LayoutJob {
    let mut job = LayoutJob {
        text: text.to_owned(),
        ..Default::default()
    };
    job.wrap.max_width = wrap;
    let mut format = TextFormat {
        font_id: font,
        color,
        line_height: Some(line_height),
        ..Default::default()
    };
    format.valign = Align::Center;
    if !text.is_empty() {
        job.sections.push(LayoutSection {
            leading_space: 0.0,
            byte_range: ByteIndex(0)..ByteIndex(text.len()),
            format,
        });
    }
    job
}

#[allow(clippy::too_many_arguments)]
fn inline_job(
    text: &str,
    layout: &InlineLayout,
    base_size: f32,
    base_family: &str,
    line_factor: f32,
    base_color: Color32,
    checked: bool,
    active: Option<(usize, usize)>,
    p: &Palette,
    wrap: f32,
) -> LayoutJob {
    let mut job = LayoutJob {
        text: text.to_owned(),
        ..Default::default()
    };
    job.wrap.max_width = wrap;
    job.break_on_newline = true;
    let line_height = base_size * line_factor;
    let active_bytes = active.map(|(start, end)| {
        (
            markdown::char_to_byte(text, start),
            markdown::char_to_byte(text, end),
        )
    });

    for piece in &layout.pieces {
        let style = piece.style;
        let revealed = piece.marker
            && active_bytes.is_some_and(|(start, end)| {
                piece.group_range.start <= end && piece.group_range.end >= start
            });

        let font_size = if piece.marker && !revealed {
            1.0
        } else if style.code {
            base_size * 0.92
        } else {
            base_size
        };

        let font_family = if style.code {
            FONT_MONO
        } else if style.bold && style.italic {
            FONT_SEMIBOLD_ITALIC
        } else if style.bold {
            FONT_SEMIBOLD
        } else if style.italic {
            FONT_ITALIC
        } else {
            base_family
        };

        let color = if piece.marker {
            if revealed {
                p.faint
            } else {
                Color32::TRANSPARENT
            }
        } else if style.link {
            p.accent_text
        } else if checked {
            p.muted
        } else {
            base_color
        };

        let underline = if style.link && !piece.marker {
            Stroke::new(1.0, p.accent_text.gamma_multiply(0.7))
        } else {
            Stroke::NONE
        };
        let strikethrough = if style.strike || checked {
            Stroke::new(1.2, color)
        } else {
            Stroke::NONE
        };

        let format = TextFormat {
            font_id: FontId::new(font_size, family(font_family)),
            color,
            background: if style.code {
                p.code_bg
            } else {
                Color32::TRANSPARENT
            },
            expand_bg: if style.code { 1.5 } else { 0.0 },
            underline,
            strikethrough,
            line_height: Some(line_height),
            valign: Align::Center,
            ..Default::default()
        };

        job.sections.push(LayoutSection {
            leading_space: 0.0,
            byte_range: ByteIndex(piece.range.start)..ByteIndex(piece.range.end),
            format,
        });
    }

    job
}

pub(crate) struct SpellMenu {
    pub(crate) popup_id: Id,
    anchor: egui::Pos2,
    range: (usize, usize),
    word: String,
    suggestions: Vec<String>,
}

enum SpellMenuAction {
    Replace(String),
    Add,
    Ignore,
}

impl SpellMenu {
    fn show(&self, response: &egui::Response, p: &Palette) -> Option<SpellMenuAction> {
        egui::Popup::context_menu(response)
            .anchor(self.anchor)
            .frame(widgets::popup_frame(p))
            .show(|ui| {
                ui.set_width(240.0);
                for suggestion in &self.suggestions {
                    if widgets::menu_row(ui, suggestion, None, false, false, p).clicked() {
                        ui.close();
                        return Some(SpellMenuAction::Replace(suggestion.clone()));
                    }
                }
                if !self.suggestions.is_empty() {
                    ui.separator();
                }
                for (label, action) in [
                    ("Adicionar ao dicionário", SpellMenuAction::Add),
                    ("Ignorar", SpellMenuAction::Ignore),
                ] {
                    if widgets::menu_row(ui, label, None, false, false, p).clicked() {
                        ui.close();
                        return Some(action);
                    }
                }
                None
            })
            .and_then(|result| result.inner)
    }
}

// The two cursor affinities keep a word ending at a wrap boundary on its
// last occupied row and a word starting there on the next row.
fn spell_segments(
    galley: &egui::Galley,
    (start, end): (usize, usize),
) -> impl Iterator<Item = (Rect, f32)> + '_ {
    let start = galley.layout_from_cursor(CCursor {
        prefer_next_row: true,
        ..CCursor::new(start)
    });
    let end = galley.layout_from_cursor(CCursor::new(end));
    (start.row..=end.row).filter_map(move |index| {
        let row = galley.rows.get(index)?;
        let left = if index == start.row {
            start.column
        } else {
            CharIndex::ZERO
        };
        let right = if index == end.row {
            end.column
        } else {
            row.char_count_excluding_newline()
        };
        let glyph = row.glyphs.get(left.0)?;
        let rect = Rect::from_min_max(
            pos2(row.pos.x + row.x_offset(left), row.min_y()),
            pos2(row.pos.x + row.x_offset(right), row.max_y()),
        );
        (rect.width() > 0.0).then_some((rect, row.pos.y + glyph.pos.y))
    })
}

fn spell_menu<'a>(
    ui: &Ui,
    response: &egui::Response,
    output: &egui::text_edit::TextEditOutput,
    ranges: &[(usize, usize)],
    zoom: f32,
    color: Color32,
    open_menu: &'a mut Option<SpellMenu>,
) -> Option<&'a SpellMenu> {
    let galley = &output.galley;
    let origin = (output.galley_pos - vec2(galley.rect.left(), 0.0)).to_vec2();
    let secondary_clicked = response.secondary_clicked();
    let (anchor, pointer) = if secondary_clicked {
        let to_global = ui
            .ctx()
            .layer_transform_to_global(response.layer_id)
            .unwrap_or_default();
        // egui's interaction position also tracks motion after the release in this frame.
        let anchor = if response.long_touched() {
            response.interact_pointer_pos().map(|pos| to_global * pos)
        } else {
            ui.input(|input| {
                input.events.iter().rev().find_map(|event| match event {
                    egui::Event::PointerButton {
                        pos,
                        button: egui::PointerButton::Secondary,
                        pressed: false,
                        ..
                    } => Some(*pos),
                    _ => None,
                })
            })
        };
        let pointer = anchor
            .map(|pos| to_global.inverse() * pos)
            .filter(|&pos| ui.clip_rect().contains(pos));
        (anchor, pointer)
    } else {
        (None, None)
    };
    let mut hit = None;
    if !ranges.is_empty() && ui.is_rect_visible(response.rect) {
        let painter = ui.painter().with_clip_rect(response.rect);
        for &range in ranges {
            for (rect, baseline) in spell_segments(galley, range) {
                let rect = rect.translate(origin);
                if pointer.is_some_and(|pos| rect.contains(pos)) {
                    hit = Some(range);
                }
                if painter.clip_rect().intersects(rect) {
                    let center = baseline + origin.y + 2.5 * zoom;
                    let step = 2.0 * zoom;
                    let steps = (rect.width() / step).ceil() as usize;
                    let points = (0..=steps)
                        .map(|i| {
                            let x = (rect.left() + i as f32 * step).min(rect.right());
                            let amplitude = if i % 2 == 0 { -0.8 } else { 0.8 };
                            pos2(x, center + amplitude * zoom)
                        })
                        .collect();
                    painter.add(Shape::line(points, Stroke::new(zoom, color)));
                }
            }
        }
    }
    let popup_id = egui::Popup::default_response_id(response);
    let text = galley.text();
    let word_at = |(start, end)| {
        &text[markdown::char_to_byte(text, start)..markdown::char_to_byte(text, end)]
    };

    if secondary_clicked {
        *open_menu = hit.zip(anchor).map(|(range, anchor)| {
            let word = word_at(range).to_owned();
            let suggestions = Spell::new().suggest(&word, 5);
            SpellMenu {
                popup_id,
                anchor,
                range,
                word,
                suggestions,
            }
        });
        return open_menu.as_ref();
    }
    let menu = open_menu
        .as_ref()
        .filter(|menu| menu.popup_id == popup_id)?;
    if !egui::Popup::is_id_open(ui.ctx(), popup_id) {
        *open_menu = None;
    } else if ranges.binary_search(&menu.range).is_ok() && word_at(menu.range) == menu.word {
        return open_menu.as_ref();
    } else {
        egui::Popup::close_id(ui.ctx(), popup_id);
        *open_menu = None;
    }
    None
}

fn open_url(url: &str) {
    let url = if url.contains("://") {
        url.to_owned()
    } else {
        format!("https://{url}")
    };
    #[cfg(target_os = "linux")]
    {
        let _ = std::process::Command::new("xdg-open").arg(&url).spawn();
    }
    #[cfg(target_os = "macos")]
    {
        let _ = std::process::Command::new("open").arg(&url).spawn();
    }
    #[cfg(windows)]
    {
        let _ = std::process::Command::new("cmd")
            .args(["/C", "start", "", &url])
            .spawn();
    }
}

pub fn status_bar(app: &mut App, ui: &mut Ui) {
    let p = app.palette;
    let words: usize = std::iter::once(app.page.meta.title.as_str())
        .chain(app.page.blocks.iter().map(|block| block.text.as_str()))
        .map(|text| text.split_whitespace().count())
        .sum();
    ui.horizontal(|ui| {
        ui.add_space(14.0);
        ui.spacing_mut().item_spacing.x = 6.0;
        let (dot, _) = ui.allocate_exact_size(vec2(6.0, 6.0), Sense::hover());
        let color = if app.dirty { p.faint } else { p.accent };
        ui.painter().circle_filled(dot.center(), 3.0, color);
        let label = if app.dirty { "Editando…" } else { "Salvo" };
        ui.label(RichText::new(label).size(11.5).color(p.faint));
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            ui.add_space(12.0);
            let zoom = (app.zoom * 100.0).round() as i32;
            ui.label(RichText::new(format!("{zoom}%")).size(11.5).color(p.faint));
            ui.label(RichText::new("·").size(11.5).color(p.faint));
            ui.label(
                RichText::new(plural(words, "palavra", "palavras"))
                    .size(11.5)
                    .color(p.faint),
            );
            ui.label(RichText::new("·").size(11.5).color(p.faint));
            let label = ui.label(RichText::new("SQLite local").size(11.5).color(p.faint));
            if let Some(store) = app.store.as_ref() {
                label.on_hover_text(format!("Arquivo: {}", store.path().display()));
            }
        });
    });
}

/// Vertical slack for drag hit-testing, in logical points before zoom. It
/// bridges the inter-block gap without letting far-away blocks win.
const DRAG_HIT_TOLERANCE: f32 = 8.0;

fn editor_viewport_id() -> Id {
    Id::unique("simion-editor-viewport")
}

/// Only keyboard-driven span changes may scroll; an active pointer drag
/// must never schedule a scroll (#88).
fn span_should_scroll(text_dragging: bool) -> bool {
    !text_dragging
}

/// Pick the block under `pos`. A press needs the exact rect. A drag accepts
/// a rect expanded vertically by `tolerance` and ignores x, so the pointer
/// may leave the text column sideways; above, below or far between blocks
/// there is no hit, and the caller keeps its previous head.
fn pick_text_block(
    rects: impl Iterator<Item = (usize, Rect)>,
    pos: egui::Pos2,
    dragging: bool,
    tolerance: f32,
) -> Option<usize> {
    rects
        .filter(|(_, r)| {
            if dragging {
                r.y_range().expand(tolerance).contains(pos.y)
            } else {
                r.contains(pos)
            }
        })
        .min_by(|(_, a), (_, b)| {
            let distance = |r: &Rect| (pos.y - pos.y.clamp(r.top(), r.bottom())).abs();
            distance(a).total_cmp(&distance(b))
        })
        .map(|(index, _)| index)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Block;
    use egui::{Event, RawInput};

    /// Runs the real editor headless, so text fields, galleys and key
    /// handling behave as in the app.
    struct Harness {
        app: App,
        ctx: egui::Context,
        copied: Vec<String>,
        last_actions: Vec<Action>,
        selection_rects: Vec<Rect>,
    }

    impl Harness {
        fn new(title: &str, blocks: &[(BlockKind, &str)]) -> Self {
            let ctx = egui::Context::default();
            crate::theme::install_fonts(&ctx);
            let mut app = App::blank();
            crate::theme::apply(&ctx, &app.palette, 1.0);
            app.page.meta.title = title.to_owned();
            app.page.blocks = blocks
                .iter()
                .map(|(kind, text)| {
                    let mut block = Block::new(app.ids.next(), *kind);
                    block.text = (*text).to_owned();
                    block
                })
                .collect();
            let mut harness = Self {
                app,
                ctx,
                copied: Vec::new(),
                last_actions: Vec::new(),
                selection_rects: Vec::new(),
            };
            harness.idle();
            harness
        }

        fn frame(&mut self, events: Vec<Event>) {
            let input = RawInput {
                screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(900.0, 700.0))),
                events,
                ..Default::default()
            };
            let app = &mut self.app;
            let mut actions = Vec::new();
            let mut output = self.ctx.run_ui(input, |ui| {
                let ctx = ui.ctx().clone();
                app.handle_paste(&ctx);
                app.handle_keys(&ctx);
                app.editor(ui, &mut actions);
                app.after_frame(&ctx);
            });
            self.last_actions = actions;
            fn selection_rects(shape: &Shape, color: Color32, rects: &mut Vec<Rect>) {
                match shape {
                    Shape::Vec(shapes) => {
                        for shape in shapes {
                            selection_rects(shape, color, rects);
                        }
                    }
                    Shape::Rect(rect) if rect.fill == color => rects.push(rect.rect),
                    _ => {}
                }
            }
            self.selection_rects.clear();
            for shape in &output.shapes {
                selection_rects(
                    &shape.shape,
                    self.app.palette.selection,
                    &mut self.selection_rects,
                );
            }
            // No renderer here: the font atlas updates are dropped on purpose.
            output.textures_delta.clear();
            for command in output.platform_output.commands {
                if let egui::OutputCommand::CopyText(text) = command {
                    self.copied.push(text);
                }
            }
        }

        fn idle(&mut self) {
            self.frame(Vec::new());
            self.frame(Vec::new());
        }

        fn key(&mut self, key: Key, modifiers: Modifiers) {
            self.frame(vec![Event::Key {
                key,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers,
            }]);
            self.idle();
        }

        fn event(&mut self, event: Event) {
            self.frame(vec![event]);
            self.idle();
        }

        fn type_text(&mut self, text: &str) {
            self.event(Event::Text(text.to_owned()));
        }

        fn click(&mut self, pos: egui::Pos2) -> Vec<Action> {
            self.frame(vec![Event::PointerMoved(pos)]);
            self.frame(vec![Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed: true,
                modifiers: Modifiers::NONE,
            }]);
            self.frame(vec![Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: Modifiers::NONE,
            }]);
            let actions = std::mem::take(&mut self.last_actions);
            self.idle();
            actions
        }

        fn id(&self, index: usize) -> u64 {
            self.app.page.blocks[index].id
        }

        /// Puts the caret in block `index`, as a click would.
        fn caret_in(&mut self, index: usize, caret: usize) {
            let id = self.id(index);
            self.app.focus_block(id, caret);
            self.idle();
        }

        fn click_in(&mut self, index: usize, caret: usize) {
            let (galley, origin) = self.app.block_galleys[&self.id(index)].clone();
            let pos = origin
                + galley
                    .pos_from_cursor(CCursor::new(caret))
                    .center()
                    .to_vec2();
            self.frame(vec![
                Event::PointerMoved(pos),
                Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed: true,
                    modifiers: Modifiers::NONE,
                },
            ]);
            self.frame(vec![Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: Modifiers::NONE,
            }]);
            self.idle();
        }

        fn texts(&self) -> Vec<&str> {
            self.app
                .page
                .blocks
                .iter()
                .map(|block| block.text.as_str())
                .collect()
        }
    }

    fn long_text() -> String {
        (1..=40)
            .map(|i| format!("word{i:02}"))
            .collect::<Vec<_>>()
            .join(" ")
    }

    fn drag_text(h: &mut Harness, a: (usize, usize), b: (usize, usize)) {
        let point = |h: &Harness, (index, col)| {
            let (g, origin) = &h.app.block_galleys[&h.id(index)];
            *origin + g.pos_from_cursor(CCursor::new(col)).center().to_vec2()
        };
        let start = point(h, a);
        let end = point(h, b);
        h.frame(vec![
            Event::PointerMoved(start),
            Event::PointerButton {
                pos: start,
                button: egui::PointerButton::Primary,
                pressed: true,
                modifiers: Modifiers::NONE,
            },
        ]);
        h.frame(vec![Event::PointerMoved(end)]);
        h.frame(vec![Event::PointerButton {
            pos: end,
            button: egui::PointerButton::Primary,
            pressed: false,
            modifiers: Modifiers::NONE,
        }]);
        h.idle();
    }

    #[test]
    fn drag_hit_test_requires_pointer_near_a_block() {
        let rects = [
            (0, Rect::from_min_max(pos2(0.0, 100.0), pos2(400.0, 130.0))),
            (1, Rect::from_min_max(pos2(0.0, 132.0), pos2(400.0, 160.0))),
            (2, Rect::from_min_max(pos2(0.0, 300.0), pos2(400.0, 330.0))),
        ];
        let pick = |y: f32, x: f32, dragging| {
            pick_text_block(rects.iter().copied(), pos2(x, y), dragging, 8.0)
        };
        // Above every block: no hit (it used to snap to block 0).
        assert_eq!(pick(10.0, 50.0, true), None);
        assert_eq!(pick(91.0, 50.0, true), None);
        // Below every block.
        assert_eq!(pick(400.0, 50.0, true), None);
        // Far between blocks.
        assert_eq!(pick(220.0, 50.0, true), None);
        // Inside a block, including outside the text column horizontally.
        assert_eq!(pick(115.0, 50.0, true), Some(0));
        assert_eq!(pick(115.0, 900.0, true), Some(0));
        assert_eq!(pick(315.0, 50.0, true), Some(2));
        // Small gaps and edges are bridged by the tolerance; nearest wins.
        assert_eq!(pick(131.0, 50.0, true), Some(0));
        assert_eq!(pick(131.5, 50.0, true), Some(1));
        assert_eq!(pick(95.0, 50.0, true), Some(0));
        assert_eq!(pick(166.0, 50.0, true), Some(1));
        // A press still needs the exact rect.
        assert_eq!(pick(95.0, 50.0, false), None);
        assert_eq!(pick(115.0, 900.0, false), None);
        assert_eq!(pick(115.0, 50.0, false), Some(0));
    }

    #[test]
    fn span_scroll_only_outside_pointer_drag() {
        assert!(span_should_scroll(false));
        assert!(!span_should_scroll(true));
    }

    fn press(h: &mut Harness, pos: egui::Pos2, pressed: bool) {
        h.frame(vec![
            Event::PointerMoved(pos),
            Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: Modifiers::NONE,
            },
        ]);
    }

    #[test]
    fn cross_block_drag_never_scrolls_or_jumps_to_top() {
        let texts: Vec<String> = (0..40).map(|i| format!("paragrafo {i:02}")).collect();
        let blocks: Vec<_> = texts
            .iter()
            .map(|t| (BlockKind::Paragraph, t.as_str()))
            .collect();
        let mut h = Harness::new("", &blocks);
        // Scroll down so block 0 is above the viewport but still laid out.
        for _ in 0..2 {
            h.key(Key::PageDown, Modifiers::NONE);
            h.idle();
        }
        let viewport: Rect = h.ctx.data(|d| d.get_temp(editor_viewport_id())).unwrap();
        let visible: Vec<usize> = (0..40)
            .filter(|&i| {
                h.app
                    .block_rects
                    .get(&h.id(i))
                    .is_some_and(|r| viewport.contains_rect(*r))
            })
            .collect();
        assert!(visible.len() > 6, "{visible:?}");
        assert!(visible[0] > 0);
        let (from, to) = (visible[2], visible[5]);
        let top = |h: &Harness| h.app.block_rects[&h.id(from)].top();
        let before = top(&h);
        let center =
            |h: &Harness, i| h.app.block_rects[&h.id(i)].left_center() + vec2(GUTTER + 20.0, 0.0);

        let start = center(&h, from);
        press(&mut h, start, true);
        for i in from..=to {
            let p = center(&h, i);
            h.frame(vec![Event::PointerMoved(p)]);
            assert_eq!(top(&h), before, "scrolled while dragging over {i}");
        }
        h.frame(vec![Event::PointerMoved(center(&h, to))]);
        assert_eq!(h.app.text_span.map(|s| s.head.0), Some(to));
        assert!(h.app.scroll_to.is_none());

        // Leave the editor upwards: the head stays on the last valid block.
        let above = pos2(start.x, viewport.top() - 20.0);
        for _ in 0..4 {
            h.frame(vec![Event::PointerMoved(above)]);
            assert_eq!(top(&h), before);
            assert_eq!(h.app.text_span.map(|s| s.head.0), Some(to));
        }
        // Back inside, upwards, then release.
        let p = center(&h, from + 1);
        h.frame(vec![Event::PointerMoved(p)]);
        assert_eq!(h.app.text_span.map(|s| s.head.0), Some(from + 1));
        press(&mut h, p, false);
        h.idle();
        assert_eq!(top(&h), before);
        let span = h.app.text_span.unwrap();
        assert_eq!(span.anchor.0, from);
        assert_eq!(span.head.0, from + 1);
        assert!(!h.app.text_dragging);
    }

    fn bar_state(h: &Harness) -> FormatBarState {
        h.ctx.data(|d| d.get_temp(format_bar_id())).unwrap()
    }

    fn selected_word() -> Harness {
        let mut h = Harness::new("", &[(BlockKind::Paragraph, "palavra")]);
        h.click_in(0, 0);
        h.app.activate_span(
            &h.ctx,
            TextSpan {
                anchor: (0, 0),
                head: (0, 7),
            },
        );
        h.idle();
        h
    }

    fn fixed_bar_state(h: &Harness) -> FormatBarState {
        h.ctx
            .data(|d| d.get_temp(format_bar_id().with("fixed")))
            .unwrap()
    }

    #[test]
    fn fixed_format_bar_visibility_and_disabled_controls() {
        let mut h = Harness::new("", &[(BlockKind::Paragraph, "palavra")]);
        assert!(fixed_bar_state(&h).rect.is_none());
        h.app.format_bar_visible = true;
        h.idle();
        assert_eq!(fixed_bar_state(&h).buttons.len(), 6);
        for button in fixed_bar_state(&h).buttons {
            h.click(button.center());
        }
        assert_eq!(h.texts(), vec!["palavra"]);
        assert!(!egui::Popup::is_id_open(
            &h.ctx,
            format_menu_id().with("fixed")
        ));
        h.app.page.blocks[0].kind = BlockKind::Divider;
        h.app.block_selection = Some((h.id(0), h.id(0)));
        h.idle();
        h.click(fixed_bar_state(&h).buttons[5].center());
        assert!(!egui::Popup::is_id_open(
            &h.ctx,
            format_menu_id().with("fixed")
        ));
        h.app.format_bar_visible = false;
        h.idle();
        assert!(fixed_bar_state(&h).rect.is_none());
    }

    #[test]
    fn fixed_format_bar_native_selection_focus_typing_and_undo() {
        let mut h = Harness::new("", &[(BlockKind::Paragraph, "palavra alvo")]);
        h.app.format_bar_visible = true;
        h.caret_in(0, 0);
        h.app.pending = Some(PendingFocus {
            target: Focus::Block(h.id(0)),
            range: Some((7, 0)),
            select_all: false,
        });
        h.idle();
        let focus = h.ctx.memory(|m| m.focused());
        h.click(fixed_bar_state(&h).buttons[0].center());
        assert_eq!(h.texts(), vec!["**palavra** alvo"]);
        assert_eq!(h.ctx.memory(|m| m.focused()), focus);
        assert!(h.app.text_span.is_none());
        let range = TextEditState::load(&h.ctx, block_te_id(h.id(0)))
            .unwrap()
            .cursor
            .char_range()
            .unwrap();
        assert_eq!((range.secondary.index.0, range.primary.index.0), (9, 2));
        h.key(Key::Z, Modifiers::COMMAND);
        assert_eq!(h.texts(), vec!["palavra alvo"]);
        h.type_text("X");
        assert!(h.app.page.blocks[0].text.contains('X'));
        assert_eq!(h.ctx.memory(|m| m.focused()), focus);
    }

    #[test]
    fn fixed_format_bar_escape_closes_menu_without_collapsing_selection() {
        let mut h = selected_word();
        h.app.format_bar_visible = true;
        h.idle();
        let span = h.app.text_span;
        h.click(fixed_bar_state(&h).buttons[5].center());
        let menu_id = format_menu_id().with("fixed");
        assert!(egui::Popup::is_id_open(&h.ctx, menu_id));
        h.key(Key::Escape, Modifiers::NONE);
        assert!(!egui::Popup::is_id_open(&h.ctx, menu_id));
        assert_eq!(h.app.text_span, span);
        assert!(fixed_bar_state(&h).rect.is_some());
    }

    #[test]
    fn fixed_format_bar_type_menu_preserves_span_and_single_undo() {
        let mut h = selected_word();
        h.app.format_bar_visible = true;
        h.idle();
        let span = h.app.text_span;
        let count = h.app.history.undo.len();
        h.click(fixed_bar_state(&h).buttons[5].center());
        let menu_id = format_menu_id().with("fixed");
        assert!(egui::Popup::is_id_open(&h.ctx, menu_id));
        let rect = fixed_bar_state(&h).menu.unwrap();
        let gap = h.ctx.global_style().spacing.item_spacing.y;
        let n = BlockKind::ALL.len() as f32;
        let margin = (rect.height() - (n * 30.0 + (n - 1.0) * gap)) / 2.0;
        let i = BlockKind::ALL
            .iter()
            .position(|k| *k == BlockKind::Heading1)
            .unwrap() as f32;
        h.click(pos2(
            rect.center().x,
            rect.top() + margin + i * (30.0 + gap) + 15.0,
        ));
        assert_eq!(h.app.page.blocks[0].kind, BlockKind::Heading1);
        assert_eq!(h.texts(), vec!["palavra"]);
        assert_eq!(h.app.text_span, span);
        assert_eq!(h.app.history.undo.len(), count + 1);
        h.key(Key::Z, Modifiers::COMMAND);
        assert_eq!(h.app.page.blocks[0].kind, BlockKind::Paragraph);
        assert_eq!(h.texts(), vec!["palavra"]);
    }

    #[test]
    fn format_bar_consecutive_pointer_clicks_toggle_bold() {
        let mut h = Harness::new("", &[(BlockKind::Paragraph, "palavra alvo")]);
        h.click_in(0, 0);
        h.app.activate_span(
            &h.ctx,
            TextSpan {
                anchor: (0, 0),
                head: (0, 7),
            },
        );
        h.idle();
        let focus = h.ctx.memory(|m| m.focused());
        let pos = bar_state(&h).buttons[0].center();
        for expected in ["**palavra** alvo", "palavra alvo"] {
            h.frame(vec![
                Event::PointerMoved(pos),
                Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed: true,
                    modifiers: Modifiers::NONE,
                },
            ]);
            assert!(bar_state(&h).rect.is_some());
            assert!(h.app.text_span.is_some());
            h.frame(vec![Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: Modifiers::NONE,
            }]);
            assert_eq!(h.texts(), vec![expected]);
            assert!(bar_state(&h).rect.is_some());
            assert_eq!(h.ctx.memory(|m| m.focused()), focus);
            h.idle();
        }
        assert_eq!(h.app.text_span.unwrap().ordered(), ((0, 0), (0, 7)));
    }

    #[test]
    fn format_bar_span_toggle_preserves_selection_and_focus() {
        let mut h = selected_word();
        assert!(bar_state(&h).rect.is_some());
        let focus = h.ctx.memory(|m| m.focused());
        h.click(bar_state(&h).buttons[0].center());
        assert_eq!(h.texts(), vec!["**palavra**"]);
        assert_eq!(h.app.text_span.unwrap().ordered(), ((0, 2), (0, 9)));
        assert_eq!(h.ctx.memory(|m| m.focused()), focus);
        assert!(h.app.pending.is_none());
        h.click(bar_state(&h).buttons[0].center());
        assert_eq!(h.texts(), vec!["palavra"]);
        assert_eq!(h.app.text_span.unwrap().ordered(), ((0, 0), (0, 7)));
    }

    #[test]
    fn format_bar_matches_bold_shortcut() {
        let mut button = selected_word();
        button.click(bar_state(&button).buttons[0].center());
        let mut shortcut = Harness::new("", &[(BlockKind::Paragraph, "palavra")]);
        shortcut.click_in(0, 0);
        shortcut.app.pending = Some(PendingFocus {
            target: Focus::Block(shortcut.id(0)),
            range: Some((0, 7)),
            select_all: false,
        });
        shortcut.idle();
        shortcut.key(Key::B, Modifiers::COMMAND);
        assert_eq!(button.texts(), shortcut.texts());
    }

    #[test]
    fn format_bar_all_actions_keep_label_selected() {
        for (action, expected, offset) in [
            (1, "*palavra*", 1),
            (2, "~~palavra~~", 2),
            (3, "`palavra`", 1),
            (4, "[palavra](https://)", 1),
        ] {
            let mut h = selected_word();
            h.click(bar_state(&h).buttons[action].center());
            assert_eq!(h.texts(), vec![expected]);
            assert_eq!(
                h.app.text_span.unwrap().ordered(),
                ((0, offset), (0, offset + 7))
            );
            assert_eq!(h.app.focus, Focus::None);
        }
    }

    #[test]
    fn format_bar_native_selection_preserves_caret_direction_and_focus() {
        let mut h = Harness::new("", &[(BlockKind::Paragraph, "palavra")]);
        h.click_in(0, 0);
        h.app.pending = Some(PendingFocus {
            target: Focus::Block(h.id(0)),
            range: Some((7, 0)),
            select_all: false,
        });
        h.idle();
        let focus = h.ctx.memory(|m| m.focused());
        let before = TextEditState::load(&h.ctx, block_te_id(h.id(0)))
            .unwrap()
            .cursor
            .char_range()
            .unwrap();
        h.click(bar_state(&h).buttons[0].center());
        let after = TextEditState::load(&h.ctx, block_te_id(h.id(0)))
            .unwrap()
            .cursor
            .char_range()
            .unwrap();
        assert_eq!(h.texts(), vec!["**palavra**"]);
        assert_eq!(after.primary.index.0, before.primary.index.0 + 2);
        assert_eq!(after.secondary.index.0, before.secondary.index.0 + 2);
        assert_eq!(h.ctx.memory(|m| m.focused()), focus);
        h.click(bar_state(&h).buttons[0].center());
        assert_eq!(h.texts(), vec!["palavra"]);
        h.click_in(0, 0);
        assert!(bar_state(&h).rect.is_none());
    }

    #[test]
    fn format_bar_escape_keeps_span_and_typing_dismisses() {
        let mut h = selected_word();
        let span = h.app.text_span;
        h.key(Key::Escape, Modifiers::NONE);
        assert_eq!(h.app.text_span, span);
        assert!(bar_state(&h).rect.is_none());
        h.type_text("novo");
        assert_eq!(h.texts(), vec!["novo"]);
        assert!(bar_state(&h).rect.is_none());
    }

    #[test]
    fn format_bar_formats_only_selected_text_blocks() {
        let mut h = Harness::new(
            "",
            &[
                (BlockKind::Paragraph, "um"),
                (BlockKind::Divider, ""),
                (BlockKind::Paragraph, "dois"),
            ],
        );
        h.app.block_selection = Some((h.id(0), h.id(2)));
        let selection = h.app.block_selection;
        h.idle();
        h.click(bar_state(&h).buttons[0].center());
        assert_eq!(h.texts(), vec!["**um**", "", "**dois**"]);
        assert_eq!(h.app.block_selection, selection);
        h.app.block_selection = Some((h.id(1), h.id(1)));
        h.idle();
        assert!(bar_state(&h).rect.is_none());
    }

    fn block_menu_open(h: &mut Harness) {
        h.click(bar_state(h).buttons[5].center());
        assert!(egui::Popup::is_id_open(&h.ctx, format_menu_id()));
        assert!(bar_state(h).menu.is_some());
        assert!(bar_state(h).rect.is_some());
    }

    /// Center of the `kind` row in the open block-kind menu.
    fn block_menu_row(h: &Harness, kind: BlockKind) -> egui::Pos2 {
        let rect = bar_state(h).menu.unwrap();
        let gap = h.ctx.global_style().spacing.item_spacing.y;
        let n = BlockKind::ALL.len() as f32;
        let margin = (rect.height() - (n * 30.0 + (n - 1.0) * gap)) / 2.0;
        let i = BlockKind::ALL.iter().position(|k| *k == kind).unwrap() as f32;
        pos2(
            rect.center().x,
            rect.top() + margin + i * (30.0 + gap) + 15.0,
        )
    }

    fn pick_block_kind(h: &mut Harness, kind: BlockKind) {
        block_menu_open(h);
        let pos = block_menu_row(h, kind);
        h.click(pos);
        assert!(!egui::Popup::is_id_open(&h.ctx, format_menu_id()));
    }

    #[test]
    fn format_bar_block_menu_transforms_text_span() {
        let mut h = Harness::new("", &[(BlockKind::Paragraph, "palavra alvo")]);
        h.click_in(0, 0);
        let span = TextSpan {
            anchor: (0, 2),
            head: (0, 9),
        };
        h.app.activate_span(&h.ctx, span);
        h.idle();
        let undo_count = h.app.history.undo.len();
        pick_block_kind(&mut h, BlockKind::Heading1);
        assert_eq!(h.app.page.blocks[0].kind, BlockKind::Heading1);
        assert_eq!(h.texts(), vec!["palavra alvo"]);
        assert_eq!(h.app.text_span, Some(span));
        assert_eq!(h.app.history.undo.len(), undo_count + 1);
        assert!(bar_state(&h).rect.is_some());
    }

    #[test]
    fn format_bar_block_menu_transforms_native_selection_keeping_focus() {
        let mut h = Harness::new("", &[(BlockKind::Paragraph, "palavra")]);
        h.click_in(0, 0);
        h.app.pending = Some(PendingFocus {
            target: Focus::Block(h.id(0)),
            range: Some((7, 2)),
            select_all: false,
        });
        h.idle();
        let focus = h.ctx.memory(|m| m.focused());
        assert!(focus.is_some());
        pick_block_kind(&mut h, BlockKind::Quote);
        assert_eq!(h.app.page.blocks[0].kind, BlockKind::Quote);
        assert_eq!(h.texts(), vec!["palavra"]);
        assert_eq!(h.ctx.memory(|m| m.focused()), focus);
        let range = TextEditState::load(&h.ctx, block_te_id(h.id(0)))
            .unwrap()
            .cursor
            .char_range()
            .unwrap();
        assert_eq!((range.secondary.index.0, range.primary.index.0), (7, 2));
    }

    #[test]
    fn format_bar_block_menu_transforms_block_selection() {
        let mut h = Harness::new(
            "",
            &[
                (BlockKind::Paragraph, "um"),
                (BlockKind::Todo, "dois"),
                (BlockKind::Paragraph, "fora"),
            ],
        );
        h.app.page.blocks[1].checked = true;
        let selection = Some((h.id(0), h.id(1)));
        h.app.block_selection = selection;
        h.idle();
        pick_block_kind(&mut h, BlockKind::Todo);
        for i in [0, 1] {
            assert_eq!(h.app.page.blocks[i].kind, BlockKind::Todo);
            assert!(!h.app.page.blocks[i].checked);
        }
        assert_eq!(h.app.page.blocks[2].kind, BlockKind::Paragraph);
        assert_eq!(h.texts(), vec!["um", "dois", "fora"]);
        assert_eq!(h.app.block_selection, selection);
    }

    #[test]
    fn format_bar_block_menu_undo_restores_kind_and_text() {
        let mut h = Harness::new(
            "",
            &[(BlockKind::Bullet, "um"), (BlockKind::Paragraph, "dois")],
        );
        h.app.page.blocks[0].indent = 1;
        h.click_in(0, 0);
        h.app.activate_span(
            &h.ctx,
            TextSpan {
                anchor: (0, 1),
                head: (1, 2),
            },
        );
        h.idle();
        let before = h.app.page.blocks.clone();
        pick_block_kind(&mut h, BlockKind::Code);
        assert!(h.app.page.blocks.iter().all(|b| b.kind == BlockKind::Code));
        assert_eq!(h.app.page.blocks[0].indent, 0);
        h.key(Key::Z, Modifiers::COMMAND);
        assert_eq!(
            markdown::to_markdown(&h.app.page.blocks),
            markdown::to_markdown(&before)
        );
        assert_eq!(h.texts(), vec!["um", "dois"]);
    }

    #[test]
    fn format_bar_block_menu_marks_common_kind() {
        let mut h = Harness::new(
            "",
            &[
                (BlockKind::Heading2, "a"),
                (BlockKind::Heading2, "b"),
                (BlockKind::Quote, "c"),
            ],
        );
        h.app.block_selection = Some((h.id(0), h.id(1)));
        assert_eq!(
            h.app.format_bar_common_kind(&h.ctx),
            Some(BlockKind::Heading2)
        );
        h.app.block_selection = Some((h.id(1), h.id(2)));
        assert_eq!(h.app.format_bar_common_kind(&h.ctx), None);
        h.app.block_selection = None;
        h.app.text_span = Some(TextSpan {
            anchor: (0, 0),
            head: (1, 1),
        });
        assert_eq!(
            h.app.format_bar_common_kind(&h.ctx),
            Some(BlockKind::Heading2)
        );
        h.app.text_span = Some(TextSpan {
            anchor: (0, 0),
            head: (2, 1),
        });
        assert_eq!(h.app.format_bar_common_kind(&h.ctx), None);
    }

    #[test]
    fn format_bar_block_menu_escape_closes_menu_first() {
        let mut h = selected_word();
        let span = h.app.text_span;
        block_menu_open(&mut h);
        h.key(Key::Escape, Modifiers::NONE);
        assert!(!egui::Popup::is_id_open(&h.ctx, format_menu_id()));
        assert!(bar_state(&h).rect.is_some());
        assert_eq!(h.app.text_span, span);
        h.key(Key::Escape, Modifiers::NONE);
        assert!(bar_state(&h).rect.is_none());
        assert_eq!(h.app.text_span, span);
    }

    #[test]
    fn format_bar_block_menu_click_outside_dismisses() {
        let mut h = Harness::new(
            "",
            &[
                (BlockKind::Paragraph, "palavra"),
                (BlockKind::Paragraph, "outra"),
            ],
        );
        h.click_in(0, 0);
        h.app.activate_span(
            &h.ctx,
            TextSpan {
                anchor: (0, 0),
                head: (0, 7),
            },
        );
        h.idle();
        block_menu_open(&mut h);
        h.click(pos2(850.0, 650.0));
        assert!(!egui::Popup::is_id_open(&h.ctx, format_menu_id()));
        assert!(bar_state(&h).rect.is_none());
        assert_eq!(h.app.page.blocks[0].kind, BlockKind::Paragraph);
    }

    #[test]
    fn spell_context_menu_prioritizes_word_and_replacement_is_undoable() {
        let original = "Olá **parabens** final";
        let mut h = Harness::new("", &[(BlockKind::Paragraph, original)]);
        let (galley, origin) = h.app.block_galleys[&h.id(0)].clone();
        let word = spell_segments(&galley, (6, 14)).next().unwrap().0;
        let typo_pos = origin + vec2(word.right() - 0.5, word.center().y);
        let whitespace = origin + vec2(galley.rect.right() + 24.0, word.center().y);
        for (pos, moved_to) in [
            (whitespace, typo_pos),
            (typo_pos, typo_pos + vec2(2.0, 0.0)),
        ] {
            h.frame(vec![
                Event::PointerMoved(pos),
                Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Secondary,
                    pressed: true,
                    modifiers: Modifiers::NONE,
                },
            ]);
            h.frame(vec![
                Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Secondary,
                    pressed: false,
                    modifiers: Modifiers::NONE,
                },
                Event::PointerMoved(moved_to),
            ]);
            assert!(egui::Popup::is_any_open(&h.ctx));
            if pos == whitespace {
                assert!(h.app.spell_menu.is_none());
                assert_eq!(h.app.block_selection, Some((h.id(0), h.id(0))));
                egui::Popup::close_all(&h.ctx);
                h.app.block_selection = None;
                h.idle();
            }
        }

        assert!(h.app.block_selection.is_none());
        h.idle();
        let menu = h.app.spell_menu.as_ref().unwrap();
        assert_eq!(menu.word, "parabens");
        assert_eq!(menu.anchor, typo_pos);
        assert_eq!(
            menu.suggestions.first().map(String::as_str),
            Some("parabéns")
        );
        assert!(menu.suggestions.len() <= 5);
        let rect = egui::AreaState::load(&h.ctx, menu.popup_id).unwrap().rect();
        h.click(rect.left_top() + vec2(24.0, 21.0));
        assert_eq!(h.texts(), vec!["Olá **parabéns** final"]);
        h.key(Key::Z, Modifiers::COMMAND);
        assert_eq!(h.texts(), vec![original]);
    }

    #[test]
    fn spell_segments_cover_each_wrapped_row_only_to_the_word_boundary() {
        let ctx = egui::Context::default();
        let mut output = ctx.run_ui(RawInput::default(), |ui| {
            let word = "calculetor".repeat(6);
            let galley =
                ui.painter()
                    .layout(word, FontId::proportional(18.0), Color32::WHITE, 80.0);
            assert!(galley.rows.len() > 2);
            let first_row_end = galley.rows[0].glyphs.len();
            let first: Vec<_> = spell_segments(&galley, (0, first_row_end)).collect();
            assert_eq!(first.len(), 1);
            let rest: Vec<_> = spell_segments(&galley, (first_row_end, 60)).collect();
            assert_eq!(rest.len(), galley.rows.len() - 1);
            for ((rect, baseline), row) in first.iter().chain(&rest).zip(&galley.rows) {
                assert_eq!(*rect, row.rect());
                assert!((rect.top()..rect.bottom()).contains(baseline));
                assert!(!rect.contains(pos2(rect.right() + 0.5, rect.center().y)));
            }
        });
        output.textures_delta.clear();
    }

    #[test]
    fn spell_cache_tracks_paste_undo_and_redo_through_the_editor() {
        let kind = BlockKind::Paragraph;
        let mut h = Harness::new("", &[(kind, "Olá")]);
        let id = h.id(0);
        h.caret_in(0, 3);
        h.app.now = 1.0;
        h.event(Event::Paste(" parabens".to_owned()));
        assert_eq!(h.texts(), vec!["Olá parabens"]);
        assert!(
            h.app
                .spell
                .ranges(id, kind, "Olá parabens", 1.1, true)
                .1
                .is_some()
        );
        h.app.now = 1.5;
        h.idle();
        assert_eq!(
            h.app.spell.ranges(id, kind, "Olá parabens", 1.5, true).0,
            &[(4, 12)]
        );

        h.app.now = 2.0;
        h.key(Key::Z, Modifiers::COMMAND);
        assert_eq!(h.texts(), vec!["Olá"]);
        assert!(h.app.spell.ranges(id, kind, "Olá", 2.1, true).1.is_some());
        h.app.now = 2.5;
        h.idle();
        assert_eq!(
            h.app.spell.ranges(id, kind, "Olá", 2.5, true),
            (&[][..], None)
        );

        h.app.now = 3.0;
        h.key(Key::Z, Modifiers::COMMAND | Modifiers::SHIFT);
        assert_eq!(h.texts(), vec!["Olá parabens"]);
        assert!(
            h.app
                .spell
                .ranges(id, kind, "Olá parabens", 3.1, true)
                .1
                .is_some()
        );
        h.app.now = 3.5;
        h.idle();
        assert_eq!(
            h.app.spell.ranges(id, kind, "Olá parabens", 3.5, true).0,
            &[(4, 12)]
        );
    }

    #[test]
    fn context_menu_keeps_inside_selection_and_retargets_outside() {
        let mut h = Harness::new(
            "",
            &[
                (BlockKind::Paragraph, "A"),
                (BlockKind::Paragraph, "B"),
                (BlockKind::Paragraph, "C"),
            ],
        );
        let selection = Some((h.id(0), h.id(1)));
        h.app.block_selection = selection;
        for index in [1, 2] {
            let pos = h.app.block_rects[&h.id(index)].center();
            h.frame(vec![
                Event::PointerMoved(pos),
                Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Secondary,
                    pressed: true,
                    modifiers: Modifiers::NONE,
                },
            ]);
            h.frame(vec![Event::PointerButton {
                pos,
                button: egui::PointerButton::Secondary,
                pressed: false,
                modifiers: Modifiers::NONE,
            }]);
            assert!(egui::Popup::is_any_open(&h.ctx));
            assert_eq!(
                h.app.block_selection,
                if index == 1 {
                    selection
                } else {
                    Some((h.id(2), h.id(2)))
                }
            );
            egui::Popup::close_all(&h.ctx);
            h.idle();
        }
    }

    #[test]
    fn batch_transform_preserves_structure_selection_and_undo() {
        let mut h = Harness::new(
            "",
            &[
                (BlockKind::Paragraph, "A"),
                (BlockKind::Divider, ""),
                (BlockKind::Bullet, "B"),
                (BlockKind::Todo, "C"),
            ],
        );
        h.app.page.blocks[2].indent = 2;
        h.app.page.blocks[3].checked = true;
        let selection = Some((h.id(0), h.id(3)));
        h.app.block_selection = selection;
        h.app.begin_change();
        let before = h.app.page.blocks.clone();
        let undo_count = h.app.history.undo.len();
        h.app.transform_selection(BlockKind::Todo);
        assert_eq!(h.app.history.undo.len(), undo_count + 1);
        assert_eq!(h.app.block_selection, selection);
        assert_eq!(h.app.page.blocks[1].kind, BlockKind::Divider);
        assert_eq!(h.app.page.blocks[2].indent, 2);
        for i in [0, 2, 3] {
            assert_eq!(h.app.page.blocks[i].kind, BlockKind::Todo);
            assert!(!h.app.page.blocks[i].checked);
            assert_eq!(h.app.page.blocks[i].text, before[i].text);
        }
        h.app.undo();
        assert_eq!(
            markdown::to_markdown(&h.app.page.blocks),
            markdown::to_markdown(&before)
        );
    }

    #[test]
    fn selection_duplicate_move_and_paste() {
        let mut h = Harness::new(
            "",
            &[
                (BlockKind::Paragraph, "A"),
                (BlockKind::Bullet, "B"),
                (BlockKind::Paragraph, "C"),
            ],
        );
        h.app.block_selection = Some((h.id(0), h.id(1)));
        let selection = h.app.block_selection;
        h.app
            .apply_block_context(BlockContextAction::Duplicate, &h.ctx);
        assert_eq!(h.texts(), vec!["A", "B", "A", "B", "C"]);
        let ids: std::collections::HashSet<_> = h.app.page.blocks.iter().map(|b| b.id).collect();
        assert_eq!(ids.len(), 5);
        h.app
            .apply_block_context(BlockContextAction::Move(1), &h.ctx);
        assert_eq!(h.texts(), vec!["A", "A", "B", "B", "C"]);
        assert_eq!(h.app.block_selection, selection);
        h.app.paste_block_selection("replacement");
        assert_eq!(h.texts(), vec!["A", "replacement", "B", "C"]);
        assert!(h.app.block_selection.is_none());
    }

    #[test]
    fn selection_heading_shortcut_and_divider_only_noop() {
        let mut h = Harness::new(
            "",
            &[(BlockKind::Paragraph, "A"), (BlockKind::Paragraph, "B")],
        );
        h.app.block_selection = Some((h.id(0), h.id(1)));
        h.key(Key::Num2, Modifiers::COMMAND | Modifiers::ALT);
        assert!(
            h.app
                .page
                .blocks
                .iter()
                .all(|b| b.kind == BlockKind::Heading2)
        );
        h.app.transform_selection(BlockKind::Divider);
        let count = h.app.history.undo.len();
        h.app.transform_selection(BlockKind::Paragraph);
        assert_eq!(h.app.history.undo.len(), count);
        assert!(
            h.app
                .page
                .blocks
                .iter()
                .all(|b| b.kind == BlockKind::Divider)
        );
    }

    #[test]
    fn batched_drag_paints_and_copies_both_endpoints() {
        for reverse in [false, true] {
            let mut h = Harness::new(
                "",
                &[
                    (BlockKind::Paragraph, "alpha one"),
                    (BlockKind::Paragraph, "bravo two"),
                ],
            );
            batched_drag(&mut h, (0, 5), (1, 2), reverse);
            assert_eq!(h.app.text_span.unwrap().ordered(), ((0, 5), (1, 2)));
            for index in 0..2 {
                let (g, origin) = &h.app.block_galleys[&h.id(index)];
                let col = if index == 0 { 6 } else { 1 };
                let caret = g
                    .pos_from_cursor(CCursor::new(col))
                    .translate(origin.to_vec2());
                assert!(h.selection_rects.iter().any(|r| r.intersects(caret)));
            }
            h.event(Event::Copy);
            assert_eq!(h.copied.last().unwrap(), " one\n\nbr\n");
            h.key(Key::Backspace, Modifiers::NONE);
            assert_eq!(h.texts(), vec!["alphaavo two"]);
        }
    }

    fn batched_drag(h: &mut Harness, a: (usize, usize), b: (usize, usize), reverse: bool) {
        let point = |(index, col)| {
            let (g, origin) = &h.app.block_galleys[&h.id(index)];
            *origin + g.pos_from_cursor(CCursor::new(col)).center().to_vec2()
        };
        let (start, end) = if reverse {
            (point(b), point(a))
        } else {
            (point(a), point(b))
        };
        h.frame(vec![
            Event::PointerMoved(start),
            Event::PointerButton {
                pos: start,
                button: egui::PointerButton::Primary,
                pressed: true,
                modifiers: Modifiers::NONE,
            },
            Event::PointerMoved(end),
            Event::PointerButton {
                pos: end,
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: Modifiers::NONE,
            },
        ]);
        h.idle();
    }

    #[test]
    fn native_drag_within_single_and_wrapped_paragraphs() {
        for text in [
            "bravo two".to_owned(),
            (1..=60)
                .map(|i| format!("w{i:02}"))
                .collect::<Vec<_>>()
                .join(" "),
        ] {
            let mut h = Harness::new("", &[(BlockKind::Paragraph, &text)]);
            let end = if text.len() > 20 {
                let (g, origin) = &h.app.block_galleys[&h.id(0)];
                assert!(g.rows.len() > 1);
                // Same x, next visual row: exercise y -> row -> character.
                let start = g.pos_from_cursor(CCursor::new(2));
                h.app
                    .point_in_text(
                        *origin + vec2(start.center().x, g.rows[1].min_y() + 2.0),
                        true,
                    )
                    .unwrap()
                    .1
            } else {
                5
            };
            drag_text(&mut h, (0, 2), (0, end));
            assert!(h.app.text_span.is_none());
            h.event(Event::Copy);
            assert_eq!(h.copied.last().unwrap(), &text[2..end]);
            assert_eq!(h.app.cursor_range_for(&h.ctx, h.id(0)), Some((2, end)));
            h.type_text("Q");
            assert_eq!(h.texts(), vec![format!("{}Q{}", &text[..2], &text[end..])]);
        }
    }

    #[test]
    fn wrapped_drag_uses_pointer_row_and_column() {
        let text = (1..=60)
            .map(|i| format!("w{i:02}"))
            .collect::<Vec<_>>()
            .join(" ");
        for reverse in [false, true] {
            for x in [80.0, 160.0, 500.0] {
                for target_row in [1, 2, usize::MAX] {
                    let mut h = Harness::new(
                        "",
                        &[(BlockKind::Paragraph, &text), (BlockKind::Paragraph, "fim")],
                    );
                    let g = h.app.block_galleys[&h.id(0)].0.clone();
                    // Use visible block geometry, independently of the cached
                    // galley origin under test. Keep the paragraph unfocused.
                    let rect = h.app.block_rects[&h.id(0)];
                    let origin =
                        rect.min + vec2(GUTTER, BlockKind::Paragraph.vertical_margins().0.round());
                    assert!(origin.y > g.rows.last().unwrap().max_y());
                    assert!(g.rows.len() > 1);
                    let row = target_row.min(g.rows.len() - 1);
                    let column = g.rows[0].char_at(x - g.rows[0].pos.x).0;
                    let end = g.rows[..row]
                        .iter()
                        .map(|r| r.char_count_including_newline().0)
                        .sum::<usize>()
                        + g.rows[row].char_at(x - g.rows[row].pos.x).0;
                    assert!(end > column);
                    if row < g.rows.len() - 1 {
                        assert!(end < text.len());
                    }
                    let a = origin + vec2(x, g.rows[0].rect().center().y);
                    let b = origin + vec2(x, g.rows[row].rect().center().y);
                    assert_eq!(h.app.point_in_text(a, false), Some((0, column)));
                    assert_eq!(h.app.point_in_text(b, true), Some((0, end)));
                    let (start, finish) = if reverse { (b, a) } else { (a, b) };
                    h.frame(vec![
                        Event::PointerMoved(start),
                        Event::PointerButton {
                            pos: start,
                            button: egui::PointerButton::Primary,
                            pressed: true,
                            modifiers: Modifiers::NONE,
                        },
                    ]);
                    h.frame(vec![Event::PointerMoved(finish)]);
                    h.frame(vec![Event::PointerButton {
                        pos: finish,
                        button: egui::PointerButton::Primary,
                        pressed: false,
                        modifiers: Modifiers::NONE,
                    }]);
                    h.idle();
                    assert!(h.app.text_span.is_none());
                    h.event(Event::Copy);
                    assert_eq!(h.copied.last().unwrap(), &text[column..end]);
                    assert_eq!(h.app.cursor_range_for(&h.ctx, h.id(0)), Some((column, end)));
                    h.type_text("Q");
                    assert_eq!(
                        h.texts(),
                        vec![
                            format!("{}Q{}", &text[..column], &text[end..]),
                            "fim".to_owned()
                        ]
                    );
                }
            }
        }
    }

    #[test]
    fn drag_span_partial_endpoints_both_directions_and_copy() {
        for reverse in [false, true] {
            let mut h = Harness::new(
                "",
                &[
                    (BlockKind::Paragraph, "alpha one"),
                    (BlockKind::Divider, ""),
                    (BlockKind::Paragraph, "bravo two"),
                ],
            );
            let (a, b) = ((0, 6), (2, 6));
            drag_text(
                &mut h,
                if reverse { b } else { a },
                if reverse { a } else { b },
            );
            assert_eq!(h.app.text_span.unwrap().ordered(), (a, b));
            h.event(Event::Copy);
            assert_eq!(h.copied.last().unwrap(), "one\n\n---\n\nbravo\n");
            h.key(Key::Backspace, Modifiers::NONE);
            assert_eq!(h.texts(), vec!["alpha two"]);
        }
    }

    #[test]
    fn drag_span_wrapped_text_replacement_and_escape() {
        let text = "a long paragraph with many words ".repeat(12);
        let mut h = Harness::new("", &[(BlockKind::Paragraph, &text)]);
        assert!(h.app.block_galleys[&h.id(0)].0.rows.len() > 1);
        drag_text(&mut h, (0, 5), (0, 100));
        h.type_text("Q");
        assert_eq!(h.texts(), vec![format!("{}Q{}", &text[..5], &text[100..])]);
        drag_text(&mut h, (0, 20), (0, 3));
        let before = h.app.page.blocks[0].text.clone();
        h.key(Key::Escape, Modifiers::NONE);
        assert!(
            h.app
                .text_span
                .is_some_and(|s| s.ordered() == ((0, 3), (0, 20)))
                || h.app.cursor_range_for(&h.ctx, h.id(0)) == Some((3, 20))
        );
        h.type_text("Z");
        assert_eq!(
            h.texts(),
            vec![format!("{}Z{}", &before[..3], &before[20..])]
        );
    }

    #[test]
    fn shift_click_uses_press_anchor_before_native_cursor() {
        for (anchor, head, expected) in [
            ((0, 3), (0, 15), vec!["alpQ", "delta two charlie"]),
            ((0, 5), (0, 0), vec!["Q one bravo", "delta two charlie"]),
            ((0, 6), (1, 10), vec!["alpha Qcharlie"]),
            ((1, 10), (0, 6), vec!["alpha Qcharlie"]),
        ] {
            let mut h = Harness::new(
                "",
                &[
                    (BlockKind::Paragraph, "alpha one bravo"),
                    (BlockKind::Paragraph, "delta two charlie"),
                ],
            );
            h.click_in(anchor.0, anchor.1);
            assert_eq!(h.app.text_anchor, Some(anchor));
            // A native range is widget state, not the previous press point.
            // Even a cached zero range must not override the document anchor.
            let id = h.id(anchor.0);
            h.app.clear_block_text_selection(&h.ctx, id);
            let (g, origin) = &h.app.block_galleys[&h.id(head.0)];
            let pos = *origin + g.pos_from_cursor(CCursor::new(head.1)).center().to_vec2();
            for pressed in [true, false] {
                h.frame(vec![
                    Event::PointerMoved(pos),
                    Event::PointerButton {
                        pos,
                        button: egui::PointerButton::Primary,
                        pressed,
                        modifiers: Modifiers::SHIFT,
                    },
                ]);
            }
            assert_eq!(h.app.text_span, Some(TextSpan { anchor, head }));
            h.type_text("Q");
            assert_eq!(h.texts(), expected);
        }
    }

    #[test]
    fn shift_click_without_anchor_or_focus_starts_at_clicked_point() {
        let mut h = Harness::new("", &[(BlockKind::Paragraph, "alpha one bravo")]);
        assert_eq!(h.app.focus, Focus::None);
        assert_eq!(h.app.text_anchor, None);
        let (g, origin) = &h.app.block_galleys[&h.id(0)];
        let pos = *origin + g.pos_from_cursor(CCursor::new(6)).center().to_vec2();
        for pressed in [true, false] {
            h.frame(vec![
                Event::PointerMoved(pos),
                Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: Modifiers::SHIFT,
                },
            ]);
        }
        assert_eq!(
            h.app.text_span,
            Some(TextSpan {
                anchor: (0, 6),
                head: (0, 6),
            })
        );
        h.type_text("Q");
        assert_eq!(h.texts(), vec!["alpha Qone bravo"]);
    }

    #[test]
    fn shift_click_extends_anchor_and_cut_removes_unicode_span() {
        let mut h = Harness::new(
            "",
            &[
                (BlockKind::Paragraph, "áλpha"),
                (BlockKind::Paragraph, "brávo"),
            ],
        );
        h.click_in(0, 2);
        let (g, origin) = &h.app.block_galleys[&h.id(1)];
        let pos = *origin + g.pos_from_cursor(CCursor::new(2)).center().to_vec2();
        for pressed in [true, false] {
            h.frame(vec![
                Event::PointerMoved(pos),
                Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: Modifiers::SHIFT,
                },
            ]);
        }
        assert_eq!(h.app.text_span.unwrap().ordered(), ((0, 2), (1, 2)));
        h.event(Event::Cut);
        assert_eq!(h.copied.last().unwrap(), "pha\n\nbr\n");
        assert_eq!(h.texts(), vec!["áλávo"]);
    }

    #[test]
    fn shift_right_crosses_block_and_replaces() {
        let mut h = Harness::new(
            "",
            &[
                (BlockKind::Paragraph, "alpha"),
                (BlockKind::Paragraph, "bravo"),
            ],
        );
        h.caret_in(0, 5);
        h.key(Key::ArrowRight, Modifiers::SHIFT);
        assert_eq!(h.app.text_span.unwrap().head, (1, 0));
        h.key(Key::ArrowRight, Modifiers::SHIFT);
        h.type_text("Q");
        assert_eq!(h.texts(), vec!["alphaQravo"]);
        h.app.undo();
        assert_eq!(h.texts(), vec!["alpha", "bravo"]);
    }

    #[test]
    fn code_tab_edits_character_offsets_and_only_adjacent_spaces() {
        assert_eq!(code_tab_edit("abc", (2, 2), false), ((2, 2), "  "));
        assert_eq!(code_tab_edit("ab  c", (4, 4), true), ((2, 4), ""));
        assert_eq!(code_tab_edit("é x", (2, 2), true), ((1, 2), ""));
        assert_eq!(code_tab_edit("a\n x", (3, 3), true), ((2, 3), ""));
        assert_eq!(code_tab_edit("abc", (0, 0), true), ((0, 0), ""));
        assert_eq!(code_tab_edit("a   b", (4, 4), true), ((2, 4), ""));
    }

    #[test]
    fn history_keeps_valid_pending_focus_after_widget_structural_edits() {
        for merge in [false, true] {
            let mut h = if merge {
                Harness::new(
                    "Title",
                    &[
                        (BlockKind::Paragraph, "alpha"),
                        (BlockKind::Paragraph, "bravo"),
                    ],
                )
            } else {
                Harness::new("Title", &[(BlockKind::Paragraph, "alphabravo")])
            };
            let index = usize::from(merge);
            let source = h.id(index);
            let caret = if merge { 0 } else { 5 };
            h.caret_in(index, caret);
            h.key(
                if merge { Key::Backspace } else { Key::Enter },
                Modifiers::NONE,
            );
            let destination = h.app.focus;
            h.app.undo();
            assert_eq!(h.app.focus, Focus::Block(source));
            let pending = h.app.pending.as_ref().unwrap();
            assert_eq!(pending.target, Focus::Block(source));
            assert!(h.app.index_of(source).is_some());
            assert_eq!(pending.range, Some((caret, caret)));
            h.app.redo();
            assert_eq!(h.app.focus, destination);
            assert_eq!(h.app.pending.as_ref().unwrap().target, destination);
            h.app.undo();
            h.type_text("Q");
            assert_eq!(
                h.texts(),
                if merge {
                    vec!["alpha", "Qbravo"]
                } else {
                    vec!["alphaQbravo"]
                }
            );
        }
    }

    #[test]
    fn history_resolves_removed_widget_focus_before_requesting_focus() {
        for missing_focus in [false, true] {
            let mut h = Harness::new(
                "Title",
                &[
                    (BlockKind::Paragraph, "prefix"),
                    (BlockKind::Paragraph, "alphabravo"),
                ],
            );
            h.caret_in(1, 5);
            let source = h.id(1);
            h.key(Key::Enter, Modifiers::NONE);
            let removed = h.id(2);
            // Reproduce a snapshot carrying the split widget's stale focus.
            let snapshot = h.app.history.undo.last_mut().unwrap();
            snapshot.focus = if missing_focus {
                Focus::None
            } else {
                Focus::Block(removed)
            };
            snapshot.cursors.insert(removed, (0, 0));
            h.app.undo();
            assert_eq!(h.app.focus, Focus::Block(source));
            let pending = h.app.pending.as_ref().unwrap();
            assert_eq!(pending.target, Focus::Block(source));
            assert_eq!(pending.range, Some((5, 5)));
            assert_eq!(h.app.scroll_to, Some(source));
            h.type_text("Q");
            assert_eq!(h.texts(), vec!["prefix", "alphaQbravo"]);
            assert!(h.ctx.memory(|memory| memory.has_focus(block_te_id(source))));
        }
    }

    #[test]
    fn history_restores_split_and_merge_carets() {
        for merge in [false, true] {
            let mut h = if merge {
                Harness::new(
                    "Title",
                    &[
                        (BlockKind::Paragraph, "alpha"),
                        (BlockKind::Paragraph, "bravo"),
                    ],
                )
            } else {
                Harness::new("Title", &[(BlockKind::Paragraph, "alphabravo")])
            };
            let source = h.id(usize::from(merge));
            let caret = if merge { 0 } else { 5 };
            h.click_in(usize::from(merge), caret);
            h.key(
                if merge { Key::Backspace } else { Key::Enter },
                Modifiers::NONE,
            );
            let target = h.id(usize::from(!merge));
            let target_caret = if merge { 5 } else { 0 };
            let before = h.app.history.undo.last().unwrap();
            assert_eq!(before.focus, Focus::Block(source));
            assert_eq!(before.cursors[&source], (caret, caret));

            h.key(Key::Z, Modifiers::COMMAND);
            assert_eq!(h.app.focus, Focus::Block(source));
            assert!(h.ctx.memory(|memory| memory.has_focus(block_te_id(source))));
            assert_eq!(h.app.cursor_range_for(&h.ctx, source), Some((caret, caret)));
            assert_eq!(
                h.texts(),
                if merge {
                    vec!["alpha", "bravo"]
                } else {
                    vec!["alphabravo"]
                }
            );

            h.key(Key::Z, Modifiers::COMMAND | Modifiers::SHIFT);
            assert_eq!(h.app.focus, Focus::Block(target));
            assert!(h.ctx.memory(|memory| memory.has_focus(block_te_id(target))));
            assert_eq!(
                h.app.cursor_range_for(&h.ctx, target),
                Some((target_caret, target_caret))
            );
            assert_eq!(
                h.texts(),
                if merge {
                    vec!["alphabravo"]
                } else {
                    vec!["alpha", "bravo"]
                }
            );

            // No idle frame between undo and typing: pending focus must apply
            // before the restored TextEdit consumes this frame's input.
            h.frame(vec![
                Event::Key {
                    key: Key::Z,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers: Modifiers::COMMAND,
                },
                Event::Text("Q".to_owned()),
            ]);
            assert_eq!(
                h.texts(),
                if merge {
                    vec!["alpha", "Qbravo"]
                } else {
                    vec!["alphaQbravo"]
                }
            );
            assert_eq!(h.app.page.meta.title, "Title");
        }
    }

    #[test]
    fn structural_history_maps_source_caret_without_cached_widget_focus() {
        let mut h = Harness::new("Title", &[(BlockKind::Paragraph, "alphabravo")]);
        let source = h.id(0);
        h.app.focus = Focus::None;
        h.app.cursors.clear();
        h.app.split_block(source, (5, 5));
        h.app.undo();
        h.type_text("Q");
        assert_eq!(h.texts(), vec!["alphaQbravo"]);

        let mut h = Harness::new(
            "Title",
            &[
                (BlockKind::Paragraph, "alpha"),
                (BlockKind::Paragraph, "bravo"),
            ],
        );
        let source = h.id(1);
        h.caret_in(0, 5);
        h.app.backspace_block(source);
        h.app.undo();
        h.type_text("Q");
        assert_eq!(h.texts(), vec!["alpha", "Qbravo"]);
    }

    #[test]
    fn typing_history_groups_until_focus_movement_or_pause() {
        let mut h = Harness::new(
            "Title",
            &[(BlockKind::Paragraph, ""), (BlockKind::Paragraph, "")],
        );
        h.caret_in(0, 0);
        for text in ["x", "y", "z"] {
            h.app.now += 0.5;
            h.type_text(text);
        }
        h.key(Key::Z, Modifiers::COMMAND);
        h.idle();
        assert_eq!(h.app.page.blocks[0].text, "");
        assert_eq!(h.app.cursor_range_for(&h.ctx, h.id(0)), Some((0, 0)));
        h.key(Key::Z, Modifiers::COMMAND | Modifiers::SHIFT);
        h.idle();
        assert_eq!(h.app.page.blocks[0].text, "xyz");
        assert_eq!(h.app.cursor_range_for(&h.ctx, h.id(0)), Some((3, 3)));
        h.click_in(1, 0);
        h.type_text("y");
        h.key(Key::Z, Modifiers::COMMAND);
        h.idle();
        assert_eq!(h.app.page.blocks[0].text, "xyz");
        assert_eq!(h.app.page.blocks[1].text, "");
        h.type_text("a");
        h.app.now += 1.0;
        h.type_text("b");
        h.key(Key::Z, Modifiers::COMMAND);
        assert_eq!(h.app.page.blocks[1].text, "a");
    }

    #[test]
    fn history_restores_replaced_selection_and_limits_steps() {
        let mut h = Harness::new("Title", &[(BlockKind::Paragraph, "alpha")]);
        h.caret_in(0, 1);
        h.key(Key::ArrowRight, Modifiers::SHIFT);
        h.type_text("X");
        h.app.undo();
        h.idle();
        assert_eq!(h.app.page.blocks[0].text, "alpha");
        assert_eq!(h.app.cursor_range_for(&h.ctx, h.id(0)), Some((1, 2)));
        let range = TextEditState::load(&h.ctx, block_te_id(h.id(0)))
            .unwrap()
            .cursor
            .char_range()
            .unwrap();
        assert_eq!((range.primary.index.0, range.secondary.index.0), (2, 1));
        h.app.redo();
        h.idle();
        assert_eq!(h.app.page.blocks[0].text, "aXpha");
        assert_eq!(h.app.cursor_range_for(&h.ctx, h.id(0)), Some((2, 2)));
        for _ in 0..55 {
            h.app.now += 1.0;
            h.type_text("q");
        }
        assert_eq!(h.app.history.undo.len(), 50);
    }

    #[test]
    fn code_tab_and_soft_enter_are_single_undo_operations() {
        let mut h = Harness::new("t", &[(BlockKind::Code, "abc")]);
        h.caret_in(0, 2);
        h.app.flush_history(true);
        let before = h.app.history.undo.len();
        h.key(Key::Tab, Modifiers::NONE);
        assert_eq!(h.texts(), ["ab  c"]);
        assert_eq!(h.app.page.blocks[0].kind, BlockKind::Code);
        assert_eq!(h.app.history.undo.len(), before + 1);
        h.key(Key::Tab, Modifiers::SHIFT);
        assert_eq!(h.texts(), ["abc"]);
        assert_eq!(h.app.history.undo.len(), before + 2);
        h.app.undo();
        assert_eq!(h.texts(), ["ab  c"]);
        for kind in [
            BlockKind::Paragraph,
            BlockKind::Quote,
            BlockKind::Bullet,
            BlockKind::Code,
        ] {
            let mut h = Harness::new("t", &[(kind, "alpha")]);
            h.caret_in(0, 5);
            h.app.flush_history(true);
            let before = h.app.history.undo.len();
            h.key(Key::Enter, Modifiers::SHIFT);
            assert_eq!(h.texts(), ["alpha\n"]);
            assert_eq!(h.app.page.blocks[0].kind, kind);
            assert_eq!(h.app.history.undo.len(), before + 1);
            h.app.undo();
            assert_eq!(h.texts(), ["alpha"]);
        }
        let mut h = Harness::new("t", &[(BlockKind::Paragraph, "alpha")]);
        h.caret_in(0, 2);
        h.key(Key::Tab, Modifiers::NONE);
        assert_eq!(h.app.page.blocks[0].indent, 1);
        h.key(Key::Tab, Modifiers::SHIFT);
        assert_eq!(h.app.page.blocks[0].indent, 0);
        h.key(Key::Enter, Modifiers::NONE);
        assert_eq!(h.texts(), ["al", "pha"]);
    }

    #[test]
    fn multiline_arrows_visit_each_row_then_cross_blocks() {
        for kind in [BlockKind::Paragraph, BlockKind::Quote, BlockKind::Code] {
            let mut h = Harness::new(
                "t",
                &[
                    (BlockKind::Paragraph, "antes"),
                    (kind, "linha1\nlinha2\nlinha3"),
                    (BlockKind::Paragraph, "fim"),
                ],
            );
            h.caret_in(1, 3);
            for offset in [10, 17] {
                h.key(Key::ArrowDown, Modifiers::NONE);
                assert_eq!(h.app.focus, Focus::Block(h.id(1)));
                assert_eq!(
                    h.app.cursor_range_for(&h.ctx, h.id(1)),
                    Some((offset, offset))
                );
            }
            h.key(Key::ArrowDown, Modifiers::NONE);
            assert_eq!(h.app.focus, Focus::Block(h.id(2)));
            h.caret_in(1, 17);
            for offset in [10, 3] {
                h.key(Key::ArrowUp, Modifiers::NONE);
                assert_eq!(
                    h.app.cursor_range_for(&h.ctx, h.id(1)),
                    Some((offset, offset))
                );
            }
            h.key(Key::ArrowUp, Modifiers::NONE);
            assert_eq!(h.app.focus, Focus::Block(h.id(0)));
        }
    }

    #[test]
    fn crossing_to_a_short_neighbor_uses_directional_fallback() {
        let mut h = Harness::new(
            "t",
            &[
                (BlockKind::Paragraph, "x"),
                (BlockKind::Paragraph, "abcdefgh"),
                (BlockKind::Paragraph, "y"),
            ],
        );
        h.caret_in(1, 7);
        h.key(Key::ArrowDown, Modifiers::NONE);
        assert_eq!(h.app.cursor_range_for(&h.ctx, h.id(2)), Some((0, 0)));
        h.caret_in(1, 7);
        h.key(Key::ArrowUp, Modifiers::NONE);
        assert_eq!(h.app.cursor_range_for(&h.ctx, h.id(0)), Some((1, 1)));
    }

    #[test]
    fn visual_columns_handle_newlines_short_rows_and_unicode() {
        let h = Harness::new("t", &[(BlockKind::Paragraph, "ééé\nx\nééé")]);
        let (g, _) = &h.app.block_galleys[&h.id(0)];
        assert_eq!(g.rows.len(), 3);
        for (offset, row) in [(0, 0), (3, 0), (4, 1), (5, 1), (6, 2), (9, 2)] {
            assert_eq!(caret_row(g, CCursor::new(offset)), row);
        }
        let x = caret_x(g, CCursor::new(2));
        assert_eq!(caret_at_row_x(g, 2, x), 8);
        assert_eq!(caret_at_row_x(g, 1, x), 5);
        assert_eq!(caret_at_row_x(g, 2, -100.0), 6);
    }

    #[test]
    fn wrapped_arrows_progress_even_at_the_start_of_a_visual_row() {
        let text = long_text();
        let mut h = Harness::new(
            "t",
            &[(BlockKind::Paragraph, &text), (BlockKind::Paragraph, "fim")],
        );
        h.caret_in(0, 0);
        let rows = h.app.block_galleys[&h.id(0)].0.rows.len();
        for row in 1..rows {
            h.key(Key::ArrowDown, Modifiers::NONE);
            let state = TextEditState::load(&h.ctx, block_te_id(h.id(0))).unwrap();
            let cursor = state.cursor.char_range().unwrap().primary;
            assert_eq!(caret_row(&h.app.block_galleys[&h.id(0)].0, cursor), row);
            assert_eq!(h.app.focus, Focus::Block(h.id(0)));
        }
        h.key(Key::ArrowDown, Modifiers::NONE);
        assert_eq!(h.app.focus, Focus::Block(h.id(1)));
    }

    #[test]
    fn caret_helpers_follow_visual_rows() {
        let text = long_text();
        let h = Harness::new("t", &[(BlockKind::Paragraph, text.as_str())]);
        let laid = h.app.block_galleys.get(&h.id(0)).cloned();
        assert!(laid.is_some(), "block was not laid out");
        let Some((galley, _)) = laid else {
            return;
        };
        let rows = galley.rows.len();
        assert!(rows >= 2, "test text should wrap, got {rows} rows");
        assert_eq!(caret_row(&galley, CCursor::new(0)), 0);
        assert_eq!(caret_row(&galley, CCursor::new(text.len())), rows - 1);
        // Out-of-range carets (stale state) are clamped, not a panic.
        assert_eq!(caret_row(&galley, CCursor::new(text.len() + 50)), rows - 1);
        let x = caret_x(&galley, CCursor::new(3));
        assert_eq!(caret_at_row_x(&galley, 0, x), 3);
        let below = caret_at_row_x(&galley, 1, x);
        assert_eq!(caret_row(&galley, CCursor::new(below)), 1);
        assert_eq!(caret_at_row_x(&galley, 99, 1.0e6), text.len());
    }

    #[test]
    fn down_and_up_cross_blocks_in_one_press_keeping_the_column() {
        let mut h = Harness::new(
            "t",
            &[
                (BlockKind::Paragraph, "aaaaa one"),
                (BlockKind::Paragraph, "aaaaa two"),
            ],
        );
        h.caret_in(0, 5);
        h.key(Key::ArrowDown, Modifiers::NONE);
        h.type_text("Q");
        assert_eq!(h.texts(), ["aaaaa one", "aaaaaQ two"]);
        h.caret_in(1, 5);
        h.key(Key::ArrowUp, Modifiers::NONE);
        h.type_text("R");
        assert_eq!(h.texts(), ["aaaaaR one", "aaaaaQ two"]);
    }

    #[test]
    fn up_and_down_move_by_visual_row_inside_a_wrapped_block() {
        let text = long_text();
        let mut h = Harness::new(
            "t",
            &[
                (BlockKind::Paragraph, "above"),
                (BlockKind::Paragraph, text.as_str()),
                (BlockKind::Paragraph, "below"),
            ],
        );
        let id = h.id(1);
        h.caret_in(1, 2);
        h.key(Key::ArrowDown, Modifiers::NONE);
        assert_eq!(
            h.app.focus,
            Focus::Block(id),
            "Down on row 0 stays in the block"
        );
        // From the last row, Down leaves; Up from `below` lands on the last row.
        h.caret_in(1, text.chars().count());
        h.key(Key::ArrowDown, Modifiers::NONE);
        assert_eq!(h.app.focus, Focus::Block(h.id(2)));
        h.key(Key::ArrowUp, Modifiers::NONE);
        h.type_text("Q");
        let merged = &h.app.page.blocks[1].text;
        let q = merged.find('Q');
        assert!(
            q.is_some_and(|q| q > text.len() / 2),
            "Up should land on the last row, got {merged}"
        );
    }

    #[test]
    fn up_from_the_first_block_goes_to_the_title_and_down_comes_back() {
        let mut h = Harness::new(
            "aaaaa",
            &[
                (BlockKind::Paragraph, "aaaaaaaaaa"),
                (BlockKind::Paragraph, "x"),
            ],
        );
        h.caret_in(0, 0);
        h.key(Key::ArrowUp, Modifiers::NONE);
        assert_eq!(h.app.focus, Focus::Title);
        h.key(Key::ArrowDown, Modifiers::NONE);
        assert_eq!(h.app.focus, Focus::Block(h.id(0)));
    }

    #[test]
    fn arrows_skip_dividers() {
        let mut h = Harness::new(
            "t",
            &[
                (BlockKind::Paragraph, "one"),
                (BlockKind::Divider, ""),
                (BlockKind::Paragraph, "two"),
            ],
        );
        h.caret_in(0, 3);
        h.key(Key::ArrowDown, Modifiers::NONE);
        assert_eq!(h.app.focus, Focus::Block(h.id(2)));
        h.key(Key::ArrowUp, Modifiers::NONE);
        assert_eq!(h.app.focus, Focus::Block(h.id(0)));
    }

    #[test]
    fn left_and_right_cross_block_edges() {
        let mut h = Harness::new(
            "title",
            &[
                (BlockKind::Paragraph, "alpha"),
                (BlockKind::Paragraph, "bravo"),
            ],
        );
        h.caret_in(0, 5);
        h.key(Key::ArrowRight, Modifiers::NONE);
        h.type_text("Q");
        assert_eq!(h.texts(), ["alpha", "Qbravo"]);
        h.caret_in(1, 0);
        h.key(Key::ArrowLeft, Modifiers::COMMAND);
        h.type_text("R");
        assert_eq!(h.texts(), ["alphaR", "Qbravo"]);
        h.caret_in(0, 0);
        h.key(Key::ArrowLeft, Modifiers::NONE);
        h.type_text("S");
        assert_eq!(h.app.page.meta.title, "title");
        assert_eq!(h.texts(), ["SalphaR", "Qbravo"]);
    }

    #[test]
    fn enter_in_the_title_focuses_first_block_without_editing_title() {
        let mut h = Harness::new("titulo", &[(BlockKind::Paragraph, "alpha")]);
        h.app.focus_title(3);
        h.idle();
        h.key(Key::Enter, Modifiers::NONE);
        assert_eq!(h.app.page.meta.title, "titulo");
        assert_eq!(h.texts(), ["alpha"]);
        h.type_text("Q");
        assert_eq!(h.texts(), ["Qalpha"]);
    }

    #[test]
    fn escape_selects_the_block_and_arrows_move_the_selection() {
        let mut h = Harness::new(
            "t",
            &[
                (BlockKind::Paragraph, "a"),
                (BlockKind::Paragraph, "b"),
                (BlockKind::Paragraph, "c"),
            ],
        );
        h.caret_in(1, 1);
        h.key(Key::Escape, Modifiers::NONE);
        assert_eq!(h.app.block_selection, Some((h.id(1), h.id(1))));
        assert_eq!(h.app.focus, Focus::None);
        h.key(Key::ArrowDown, Modifiers::NONE);
        assert_eq!(h.app.block_selection, Some((h.id(2), h.id(2))));
        // First Escape closes the bar and keeps the block selection.
        h.key(Key::Escape, Modifiers::NONE);
        assert!(bar_state(&h).rect.is_none());
        assert_eq!(h.app.block_selection, Some((h.id(2), h.id(2))));
        // Second Escape leaves the selection; the caret lands at the end.
        h.key(Key::Escape, Modifiers::NONE);
        assert_eq!(h.app.block_selection, None);
        assert_eq!(h.app.focus, Focus::Block(h.id(2)));
        h.type_text("Q");
        assert_eq!(h.texts(), ["a", "b", "cQ"]);
    }

    #[test]
    fn escape_preserves_selected_blocks_and_focus() {
        let mut h = Harness::new(
            "title",
            &[
                (BlockKind::Paragraph, "alpha one"),
                (BlockKind::Paragraph, "bravo two"),
                (BlockKind::Paragraph, "charlie three"),
            ],
        );
        h.click_in(1, 4);
        h.key(Key::ArrowDown, Modifiers::SHIFT);
        assert_eq!(h.app.block_selection, Some((h.id(1), h.id(1))));
        h.key(Key::ArrowDown, Modifiers::SHIFT);
        h.key(Key::Escape, Modifiers::NONE);
        assert_eq!(h.app.focus, Focus::None);
        assert_eq!(h.app.block_selection, Some((h.id(1), h.id(2))));
        assert!(bar_state(&h).rect.is_none());
        h.key(Key::Escape, Modifiers::NONE);
        assert_eq!(h.app.block_selection, None);
        assert_eq!(h.app.focus, Focus::Block(h.id(2)));
        h.type_text("Q");
        assert_eq!(h.texts(), ["alpha one", "bravo two", "charlie threeQ"]);
    }

    #[test]
    fn second_escape_leaves_block_selection_with_caret_at_the_end() {
        let mut h = Harness::new(
            "t",
            &[
                (BlockKind::Paragraph, "alpha"),
                (BlockKind::Paragraph, "bravo"),
            ],
        );
        h.caret_in(0, 0);
        h.key(Key::Escape, Modifiers::NONE);
        assert_eq!(h.app.block_selection, Some((h.id(0), h.id(0))));
        assert!(bar_state(&h).rect.is_some());
        h.key(Key::Escape, Modifiers::NONE);
        assert!(bar_state(&h).rect.is_none());
        assert_eq!(h.app.block_selection, Some((h.id(0), h.id(0))));
        h.key(Key::Escape, Modifiers::NONE);
        assert_eq!(h.app.block_selection, None);
        assert_eq!(h.app.focus, Focus::Block(h.id(0)));
        assert_eq!(h.app.cursors.get(&h.id(0)), Some(&(5, 5)));
    }

    #[test]
    fn typing_after_leaving_block_selection_inserts_instead_of_replacing() {
        let mut h = Harness::new(
            "t",
            &[
                (BlockKind::Paragraph, "alpha"),
                (BlockKind::Paragraph, "bravo"),
                (BlockKind::Paragraph, "charlie"),
            ],
        );
        h.caret_in(1, 2);
        h.key(Key::Escape, Modifiers::NONE);
        assert_eq!(h.app.block_selection, Some((h.id(1), h.id(1))));
        h.key(Key::Escape, Modifiers::NONE);
        h.key(Key::Escape, Modifiers::NONE);
        assert_eq!(h.app.block_selection, None);
        h.type_text("Q");
        assert_eq!(h.texts(), ["alpha", "bravoQ", "charlie"]);
    }

    #[test]
    fn first_shift_arrow_selects_and_deletes_only_the_current_block() {
        for key in [Key::ArrowUp, Key::ArrowDown] {
            let mut h = Harness::new(
                "title",
                &[
                    (BlockKind::Paragraph, "alpha one"),
                    (BlockKind::Paragraph, "bravo two"),
                    (BlockKind::Paragraph, "charlie three"),
                ],
            );
            h.click_in(1, 4);
            h.key(key, Modifiers::SHIFT);
            h.key(Key::Backspace, Modifiers::NONE);
            assert_eq!(h.texts(), ["alpha one", "charlie three"]);
        }
    }

    #[test]
    fn first_row_up_reaches_title_end_and_down_reaches_block_start() {
        let mut h = Harness::new("title", &[(BlockKind::Paragraph, "alpha one")]);
        h.click_in(0, 5);
        h.key(Key::ArrowUp, Modifiers::NONE);
        h.type_text("Q");
        assert_eq!(h.app.page.meta.title, "titleQ");
        h.key(Key::End, Modifiers::NONE);
        h.key(Key::ArrowDown, Modifiers::NONE);
        h.type_text("R");
        assert_eq!(h.texts(), ["Ralpha one"]);
    }

    #[test]
    fn empty_block_removal_keeps_neighbor_identity_and_undo() {
        for kind in [BlockKind::Paragraph, BlockKind::Bullet, BlockKind::Code] {
            for forward in [false, true] {
                let mut h = Harness::new(
                    "t",
                    &[
                        (BlockKind::Heading1, "a"),
                        (kind, ""),
                        (BlockKind::Quote, "c"),
                    ],
                );
                h.app.page.blocks[1].indent = 2;
                let before = h.app.page.blocks.clone();
                let target = h.id(if forward { 2 } else { 0 });
                if forward {
                    h.app.delete_merge_forward(h.id(1));
                } else {
                    h.app.backspace_block(h.id(1));
                }
                assert_eq!(h.texts(), ["a", "c"]);
                assert_eq!(h.app.pending.as_ref().unwrap().target, Focus::Block(target));
                let caret = usize::from(!forward);
                assert_eq!(h.app.pending.as_ref().unwrap().range, Some((caret, caret)));
                h.app.undo();
                assert_eq!(h.app.page.blocks, before);
            }
        }
    }

    #[test]
    fn empty_block_keys_restore_editing_at_neighbor() {
        for (key, expected) in [(Key::Backspace, ["aQ", "c"]), (Key::Delete, ["a", "Qc"])] {
            let mut h = Harness::new(
                "t",
                &[
                    (BlockKind::Paragraph, "a"),
                    (BlockKind::Paragraph, ""),
                    (BlockKind::Paragraph, "c"),
                ],
            );
            h.caret_in(1, 0);
            h.key(key, Modifiers::NONE);
            h.type_text("Q");
            assert_eq!(h.texts(), expected);
        }
    }

    #[test]
    fn escape_preserves_reversed_block_selection() {
        let mut h = Harness::new(
            "t",
            &[(BlockKind::Paragraph, "a"), (BlockKind::Paragraph, "c")],
        );
        h.caret_in(1, 0);
        h.app.start_block_selection(&h.ctx.clone(), h.id(1));
        h.app.block_selection = Some((h.id(1), h.id(0)));
        h.idle();
        assert!(bar_state(&h).rect.is_some());
        h.key(Key::Escape, Modifiers::NONE);
        assert_eq!(h.app.block_selection, Some((h.id(1), h.id(0))));
        h.type_text("Q");
        assert_eq!(h.texts(), ["Q"]);
    }

    #[test]
    fn sole_empty_block_survives_removal() {
        let mut h = Harness::new("t", &[(BlockKind::Bullet, "")]);
        let id = h.id(0);
        h.app.backspace_block(id);
        h.app.delete_merge_forward(id);
        assert_eq!(h.app.page.blocks.len(), 1);
        assert_eq!(h.app.page.blocks[0].kind, BlockKind::Bullet);
    }

    #[test]
    fn trailing_click_reuses_one_empty_block_and_undo() {
        let mut h = Harness::new("t", &[(BlockKind::Paragraph, "c")]);
        let id = h.app.trailing_empty_block();
        assert_eq!(h.app.trailing_empty_block(), id);
        assert_eq!(h.texts(), ["c", ""]);
        h.app.undo();
        assert_eq!(h.texts(), ["c"]);
        let mut h = Harness::new("t", &[(BlockKind::Bullet, "")]);
        assert_eq!(h.app.trailing_empty_block(), h.id(0));
        assert_eq!(h.app.page.blocks.len(), 1);
    }

    #[test]
    fn page_keys_move_caret_to_visible_text() {
        let blocks = vec![(BlockKind::Paragraph, "alpha one"); 60];
        let mut h = Harness::new("title", &blocks);
        h.caret_in(0, 3);
        let top = h.app.block_rects[&h.id(0)].top();
        for key in [Key::PageDown, Key::PageDown, Key::PageUp] {
            h.key(key, Modifiers::NONE);
            let Focus::Block(id) = h.app.focus else {
                panic!("editor lost focus")
            };
            let rect = h.app.block_rects[&id];
            assert!(rect.bottom() > 32.0 && rect.top() < 700.0, "{rect:?}");
            let index = h.app.index_of(id).unwrap();
            h.type_text("Q");
            assert!(h.app.page.blocks[index].text.contains('Q'));
        }
        assert!(h.app.block_rects[&h.id(0)].top() < top - 100.0);
    }

    #[test]
    fn paging_prefers_visible_text_over_empty_blocks_and_dividers() {
        let mut blocks = vec![(BlockKind::Paragraph, "text"); 60];
        for (index, block) in blocks.iter_mut().enumerate() {
            if index % 3 == 1 {
                *block = (BlockKind::Divider, "");
            } else if index % 3 == 2 {
                *block = (BlockKind::Paragraph, "");
            }
        }
        let mut h = Harness::new("t", &blocks);
        h.caret_in(0, 0);
        for key in [Key::PageDown, Key::PageDown, Key::PageUp] {
            h.key(key, Modifiers::NONE);
            let Focus::Block(id) = h.app.focus else {
                panic!("editor lost focus")
            };
            let index = h.app.index_of(id).unwrap();
            assert_eq!(h.app.page.blocks[index].text, "text");
            assert!(index > 0);
        }
    }

    #[test]
    fn copy_and_cut_selected_blocks_as_markdown() {
        let mut h = Harness::new(
            "t",
            &[
                (BlockKind::Paragraph, "a"),
                (BlockKind::Bullet, "b"),
                (BlockKind::Paragraph, "c"),
            ],
        );
        h.caret_in(0, 1);
        h.key(Key::ArrowDown, Modifiers::SHIFT);
        h.key(Key::ArrowDown, Modifiers::SHIFT);
        h.event(Event::Copy);
        let expected = markdown::to_markdown(&h.app.page.blocks[0..2]);
        assert!(expected.contains("- b"));
        assert_eq!(h.copied.last(), Some(&expected));
        h.event(Event::Cut);
        assert_eq!(h.texts(), ["c"]);
    }

    #[test]
    fn multiline_paste_uses_caret_kind_and_one_undo() {
        for (kind, original, caret, paste, expected) in [
            (
                BlockKind::Paragraph,
                "alphabravo",
                5,
                "X\nY\nZ",
                vec!["alphaX", "Y", "Zbravo"],
            ),
            (
                BlockKind::Paragraph,
                "alpha",
                5,
                "X\nY",
                vec!["alpha", "X", "Y"],
            ),
            (
                BlockKind::Paragraph,
                "alpha",
                0,
                "X\nY",
                vec!["X", "Yalpha"],
            ),
            (BlockKind::Paragraph, "alpha", 2, "Q", vec!["alQpha"]),
            (BlockKind::Code, "", 0, "a\nb", vec!["a", "b"]),
        ] {
            let mut h = Harness::new("t", &[(kind, original)]);
            h.caret_in(0, caret);
            h.app.begin_change();
            let count = h.app.history.undo.len();
            h.event(Event::Paste(paste.to_owned()));
            assert_eq!(h.texts(), expected);
            assert!(h.app.page.blocks.iter().all(|block| block.kind == kind));
            if paste.contains('\n') {
                assert_eq!(h.app.history.undo.len(), count + 1);
                h.app.undo();
                assert_eq!(h.texts(), [original]);
            }
        }
    }

    #[test]
    fn copied_paragraphs_paste_back_as_separate_blocks() {
        let mut h = Harness::new(
            "t",
            &[
                (BlockKind::Paragraph, "alpha one"),
                (BlockKind::Paragraph, "bravo two"),
                (BlockKind::Paragraph, "delta"),
            ],
        );
        h.caret_in(0, 1);
        h.key(Key::ArrowDown, Modifiers::SHIFT);
        h.key(Key::ArrowDown, Modifiers::SHIFT);
        h.event(Event::Copy);
        let copied = h.copied.last().cloned().unwrap_or_default();
        let drafts = markdown::parse_blocks(&copied, true);
        assert_eq!(drafts.len(), 2, "copied {copied:?}");
    }

    #[test]
    fn ctrl_shift_arrows_move_the_block_without_touching_text() {
        let mut h = Harness::new(
            "t",
            &[
                (BlockKind::Paragraph, "alpha one"),
                (BlockKind::Paragraph, "bravo two"),
            ],
        );
        h.caret_in(1, 5);
        h.key(Key::ArrowUp, Modifiers::COMMAND | Modifiers::SHIFT);
        assert_eq!(h.texts(), ["bravo two", "alpha one"]);
        h.type_text("Q");
        assert_eq!(h.texts(), ["bravoQ two", "alpha one"]);
        h.key(Key::ArrowDown, Modifiers::COMMAND | Modifiers::SHIFT);
        assert_eq!(h.texts(), ["alpha one", "bravoQ two"]);
    }

    #[test]
    fn keyboard_selection_continues_and_deletes_only_selected_text() {
        let mut h = Harness::new(
            "t",
            &[
                (BlockKind::Paragraph, "alpha"),
                (BlockKind::Paragraph, "bravo"),
            ],
        );
        h.caret_in(1, 5);
        h.key(Key::ArrowLeft, Modifiers::SHIFT);
        h.key(Key::ArrowLeft, Modifiers::SHIFT);
        assert_eq!(h.app.cursor_range_for(&h.ctx, h.id(1)), Some((3, 5)));
        h.key(Key::Backspace, Modifiers::NONE);
        assert_eq!(h.texts(), ["alpha", "bra"]);
        h.caret_in(0, 0);
        h.key(Key::ArrowRight, Modifiers::CTRL | Modifiers::SHIFT);
        assert_eq!(h.app.cursor_range_for(&h.ctx, h.id(0)), Some((0, 5)));
    }

    #[test]
    fn home_end_use_visual_lines_and_ctrl_uses_page_edges() {
        let mut h = Harness::new(
            "t",
            &[
                (BlockKind::Divider, ""),
                (BlockKind::Paragraph, "alpha\nbravo\ncharlie"),
                (BlockKind::Paragraph, "last"),
                (BlockKind::Divider, ""),
            ],
        );
        h.caret_in(1, 8);
        h.key(Key::Home, Modifiers::NONE);
        assert_eq!(h.app.cursor_range_for(&h.ctx, h.id(1)), Some((6, 6)));
        h.key(Key::End, Modifiers::NONE);
        assert_eq!(h.app.cursor_range_for(&h.ctx, h.id(1)), Some((11, 11)));
        h.key(Key::End, Modifiers::COMMAND);
        assert_eq!(h.app.focus, Focus::Block(h.id(2)));
        assert_eq!(h.app.cursor_range_for(&h.ctx, h.id(2)), Some((4, 4)));
        h.key(Key::Home, Modifiers::COMMAND);
        assert_eq!(h.app.focus, Focus::Block(h.id(1)));
        assert_eq!(h.app.cursor_range_for(&h.ctx, h.id(1)), Some((0, 0)));
    }

    #[test]
    fn ctrl_a_cycles_back_to_current_block() {
        for presses in [1, 2, 3] {
            let mut h = Harness::new(
                "t",
                &[
                    (BlockKind::Paragraph, "alpha"),
                    (BlockKind::Paragraph, "bravo"),
                ],
            );
            h.caret_in(1, 2);
            for _ in 0..presses {
                h.key(Key::A, Modifiers::COMMAND);
            }
            assert_eq!(h.app.block_selection, None);
            assert_eq!(
                h.app.text_span,
                Some(TextSpan {
                    anchor: (0, 0),
                    head: (1, 5),
                })
            );
            h.app.begin_change();
            let undo_count = h.app.history.undo.len();
            h.type_text("Q");
            assert_eq!(h.app.history.undo.len(), undo_count + 1);
            assert_eq!(h.texts(), ["Q"]);
            h.app.undo();
            assert_eq!(h.texts(), ["alpha", "bravo"]);
        }
    }

    #[test]
    fn empty_block_ctrl_a_needs_two_presses_for_page_selection() {
        let mut h = Harness::new(
            "t",
            &[(BlockKind::Paragraph, "alpha"), (BlockKind::Paragraph, "")],
        );
        h.caret_in(1, 0);
        h.key(Key::A, Modifiers::COMMAND);
        assert_eq!(h.app.block_selection, None);
        assert_eq!(
            h.app.text_span,
            Some(TextSpan {
                anchor: (0, 0),
                head: (1, 0),
            })
        );
        h.key(Key::A, Modifiers::COMMAND);
        assert_eq!(h.app.block_selection, None);
        assert_eq!(
            h.app.text_span,
            Some(TextSpan {
                anchor: (0, 0),
                head: (1, 0),
            })
        );
    }

    #[test]
    fn ctrl_a_twice_selects_every_block() {
        let mut h = Harness::new(
            "t",
            &[
                (BlockKind::Paragraph, "alpha"),
                (BlockKind::Paragraph, "bravo"),
            ],
        );
        h.caret_in(1, 2);
        h.key(Key::A, Modifiers::COMMAND);
        assert_eq!(h.app.block_selection, None);
        assert_eq!(
            h.app.text_span,
            Some(TextSpan {
                anchor: (0, 0),
                head: (1, 5),
            })
        );
        h.key(Key::A, Modifiers::COMMAND);
        assert_eq!(h.app.block_selection, None);
        assert_eq!(
            h.app.text_span,
            Some(TextSpan {
                anchor: (0, 0),
                head: (1, 5),
            })
        );
        h.key(Key::Backspace, Modifiers::NONE);
        assert_eq!(h.texts(), [""]);
    }

    #[test]
    fn ctrl_shift_end_from_middle_of_ten_block_note() {
        let mut h = Harness::new(
            "t",
            &[
                (BlockKind::Paragraph, "block-0"),
                (BlockKind::Paragraph, "block-1"),
                (BlockKind::Paragraph, "block-2"),
                (BlockKind::Paragraph, "block-3"),
                (BlockKind::Paragraph, "block-4"),
                (BlockKind::Paragraph, "block-5"),
                (BlockKind::Paragraph, "block-6"),
                (BlockKind::Paragraph, "block-7"),
                (BlockKind::Paragraph, "block-8"),
                (BlockKind::Paragraph, "block-9"),
            ],
        );
        h.caret_in(4, 3);
        h.key(Key::End, Modifiers::COMMAND | Modifiers::SHIFT);
        assert_eq!(h.app.block_selection, None);
        assert_eq!(
            h.app.text_span,
            Some(TextSpan {
                anchor: (4, 3),
                head: (9, 7),
            })
        );
        // Pressing Ctrl+Shift+Home keeps the original anchor and reverses to the start.
        h.key(Key::Home, Modifiers::COMMAND | Modifiers::SHIFT);
        assert_eq!(
            h.app.text_span,
            Some(TextSpan {
                anchor: (4, 3),
                head: (0, 0),
            })
        );
        h.key(Key::End, Modifiers::COMMAND | Modifiers::SHIFT);
        h.type_text("!");
        assert_eq!(
            h.texts(),
            ["block-0", "block-1", "block-2", "block-3", "blo!"]
        );
    }

    #[test]
    fn ctrl_shift_home_from_middle_and_plain_ctrl_home_end_move_caret() {
        let mut h = Harness::new(
            "t",
            &[
                (BlockKind::Paragraph, "zero"),
                (BlockKind::Paragraph, "one"),
                (BlockKind::Paragraph, "two"),
                (BlockKind::Paragraph, "three"),
                (BlockKind::Paragraph, "four"),
                (BlockKind::Paragraph, "five"),
                (BlockKind::Paragraph, "six"),
                (BlockKind::Paragraph, "seven"),
                (BlockKind::Paragraph, "eight"),
                (BlockKind::Paragraph, "nine"),
            ],
        );
        h.caret_in(5, 2);
        h.key(Key::Home, Modifiers::COMMAND | Modifiers::SHIFT);
        assert_eq!(h.app.block_selection, None);
        assert_eq!(
            h.app.text_span,
            Some(TextSpan {
                anchor: (5, 2),
                head: (0, 0),
            })
        );
        h.type_text("X");
        assert_eq!(h.texts(), ["Xve", "six", "seven", "eight", "nine"]);

        // Plain Ctrl+End and Ctrl+Home still only move the caret without creating a span.
        h.key(Key::End, Modifiers::COMMAND);
        assert_eq!(h.app.text_span, None);
        assert_eq!(h.app.focus, Focus::Block(h.id(4)));
        assert_eq!(h.app.cursor_range_for(&h.ctx, h.id(4)), Some((4, 4)));
        h.key(Key::Home, Modifiers::COMMAND);
        assert_eq!(h.app.text_span, None);
        assert_eq!(h.app.focus, Focus::Block(h.id(0)));
        assert_eq!(h.app.cursor_range_for(&h.ctx, h.id(0)), Some((0, 0)));
    }

    #[test]
    fn ctrl_shift_home_end_coexist_with_ctrl_shift_arrows() {
        let mut h = Harness::new(
            "t",
            &[
                (BlockKind::Paragraph, "first"),
                (BlockKind::Paragraph, "second"),
                (BlockKind::Paragraph, "third"),
            ],
        );
        h.caret_in(1, 3);
        h.key(Key::ArrowUp, Modifiers::COMMAND | Modifiers::SHIFT);
        assert_eq!(h.texts(), ["second", "first", "third"]);
        assert_eq!(h.app.text_span, None);
        h.key(Key::ArrowDown, Modifiers::COMMAND | Modifiers::SHIFT);
        assert_eq!(h.texts(), ["first", "second", "third"]);
        assert_eq!(h.app.text_span, None);

        h.caret_in(1, 3);
        h.key(Key::End, Modifiers::COMMAND | Modifiers::SHIFT);
        assert_eq!(
            h.app.text_span,
            Some(TextSpan {
                anchor: (1, 3),
                head: (2, 5),
            })
        );
    }

    #[test]
    fn selection_keys_skip_non_text_edge_blocks() {
        let mut h = Harness::new(
            "t",
            &[
                (BlockKind::Divider, ""),
                (BlockKind::Paragraph, "alpha"),
                (BlockKind::Code, "let x = 1;"),
                (BlockKind::Image, ""),
                (BlockKind::Divider, ""),
            ],
        );
        h.caret_in(1, 2);
        h.key(Key::End, Modifiers::COMMAND | Modifiers::SHIFT);
        assert_eq!(
            h.app.text_span,
            Some(TextSpan {
                anchor: (1, 2),
                head: (2, 10),
            })
        );
        h.key(Key::Home, Modifiers::COMMAND | Modifiers::SHIFT);
        assert_eq!(
            h.app.text_span,
            Some(TextSpan {
                anchor: (1, 2),
                head: (1, 0),
            })
        );
        h.key(Key::A, Modifiers::COMMAND);
        assert_eq!(h.app.block_selection, None);
        assert_eq!(
            h.app.text_span,
            Some(TextSpan {
                anchor: (0, 0),
                head: (2, 10),
            })
        );
    }

    #[test]
    fn selection_keys_are_safe_noops_without_text_blocks() {
        let mut h = Harness::new("t", &[(BlockKind::Divider, ""), (BlockKind::Image, "")]);
        let focus = Focus::Block(h.id(0));
        h.app.focus = focus;
        h.key(Key::End, Modifiers::COMMAND | Modifiers::SHIFT);
        assert_eq!(h.app.text_span, None);
        assert_eq!(h.app.block_selection, None);
        assert_eq!(h.app.focus, focus);

        h.key(Key::Home, Modifiers::COMMAND | Modifiers::SHIFT);
        assert_eq!(h.app.text_span, None);
        assert_eq!(h.app.block_selection, None);
        assert_eq!(h.app.focus, focus);

        h.key(Key::A, Modifiers::COMMAND);
        assert_eq!(h.app.text_span, None);
        assert_eq!(h.app.block_selection, None);
        assert_eq!(h.app.focus, focus);
    }

    #[test]
    fn selection_keys_on_single_block_document() {
        let mut h = Harness::new("t", &[(BlockKind::Paragraph, "solo block")]);
        h.caret_in(0, 4);
        h.key(Key::End, Modifiers::COMMAND | Modifiers::SHIFT);
        assert_eq!(
            h.app.text_span,
            Some(TextSpan {
                anchor: (0, 4),
                head: (0, 10),
            })
        );
        h.key(Key::Home, Modifiers::COMMAND | Modifiers::SHIFT);
        assert_eq!(
            h.app.text_span,
            Some(TextSpan {
                anchor: (0, 4),
                head: (0, 0),
            })
        );
        h.key(Key::A, Modifiers::COMMAND);
        assert_eq!(h.app.block_selection, None);
        assert_eq!(
            h.app.text_span,
            Some(TextSpan {
                anchor: (0, 0),
                head: (0, 10),
            })
        );
    }

    #[test]
    fn selection_keys_use_unicode_char_offsets() {
        let mut h = Harness::new(
            "t",
            &[
                (BlockKind::Paragraph, "áλpha 🎉"),
                (BlockKind::Paragraph, "café 🚀"),
            ],
        );
        h.caret_in(0, 3);
        h.key(Key::End, Modifiers::COMMAND | Modifiers::SHIFT);
        assert_eq!(
            h.app.text_span,
            Some(TextSpan {
                anchor: (0, 3),
                head: (1, 6),
            })
        );
        h.key(Key::A, Modifiers::COMMAND);
        assert_eq!(
            h.app.text_span,
            Some(TextSpan {
                anchor: (0, 0),
                head: (1, 6),
            })
        );
        h.type_text("✓");
        assert_eq!(h.texts(), ["✓"]);
    }

    #[test]
    fn ctrl_a_from_middle_caret_and_ctrl_shift_a_unchanged() {
        let mut h = Harness::new(
            "t",
            &[
                (BlockKind::Paragraph, "alpha"),
                (BlockKind::Paragraph, "bravo"),
                (BlockKind::Paragraph, "charlie"),
            ],
        );
        h.caret_in(1, 3);
        h.key(Key::A, Modifiers::COMMAND | Modifiers::SHIFT);
        assert_eq!(h.app.text_span, None);
        assert_eq!(h.app.block_selection, None);

        h.key(Key::A, Modifiers::COMMAND);
        assert_eq!(h.app.block_selection, None);
        assert_eq!(
            h.app.text_span,
            Some(TextSpan {
                anchor: (0, 0),
                head: (2, 7),
            })
        );
    }

    #[test]
    fn ctrl_a_typing_and_single_undo_restores_document() {
        let mut h = Harness::new(
            "t",
            &[
                (BlockKind::Paragraph, "first"),
                (BlockKind::Paragraph, "second"),
                (BlockKind::Paragraph, "third"),
            ],
        );
        h.caret_in(1, 2);
        let undo_count = h.app.history.undo.len();
        h.key(Key::A, Modifiers::COMMAND);
        h.type_text("replaced");
        assert_eq!(h.texts(), ["replaced"]);
        assert_eq!(h.app.history.undo.len(), undo_count + 1);
        h.key(Key::Z, Modifiers::COMMAND);
        assert_eq!(h.texts(), ["first", "second", "third"]);
    }

    #[test]
    fn ctrl_a_backspace_leaves_one_empty_paragraph_without_trailing_bullet() {
        let mut h = Harness::new(
            "t",
            &[
                (BlockKind::Paragraph, "alpha"),
                (BlockKind::Bullet, "bravo"),
            ],
        );
        h.caret_in(0, 2);
        h.key(Key::A, Modifiers::COMMAND);
        h.key(Key::Backspace, Modifiers::NONE);
        assert_eq!(h.app.page.blocks.len(), 1);
        assert_eq!(h.app.page.blocks[0].kind, BlockKind::Paragraph);
        assert_eq!(h.app.page.blocks[0].text, "");
    }

    #[test]
    fn ctrl_a_typing_keeps_no_empty_bullet_from_the_tail() {
        let mut h = Harness::new(
            "t",
            &[
                (BlockKind::Paragraph, "alpha"),
                (BlockKind::Bullet, "bravo"),
            ],
        );
        h.caret_in(0, 2);
        h.key(Key::A, Modifiers::COMMAND);
        h.type_text("Q");
        assert_eq!(h.app.page.blocks.len(), 1);
        assert_eq!(h.app.page.blocks[0].kind, BlockKind::Paragraph);
        assert_eq!(h.app.page.blocks[0].text, "Q");
    }

    #[test]
    fn ctrl_a_and_copy_copies_entire_document_as_markdown() {
        let mut h = Harness::new(
            "t",
            &[
                (BlockKind::Paragraph, "alpha"),
                (BlockKind::Bullet, "bravo"),
                (BlockKind::Paragraph, "charlie"),
            ],
        );
        h.caret_in(1, 2);
        h.key(Key::A, Modifiers::COMMAND);
        h.event(Event::Copy);
        let expected = markdown::to_markdown(&h.app.page.blocks);
        assert!(expected.contains("- bravo"));
        assert_eq!(h.copied.last(), Some(&expected));
    }

    #[test]
    fn delete_at_the_end_leaves_the_caret_at_the_seam() {
        let mut h = Harness::new(
            "t",
            &[
                (BlockKind::Paragraph, "alpha"),
                (BlockKind::Paragraph, "bravo"),
            ],
        );
        h.caret_in(0, 5);
        h.key(Key::Delete, Modifiers::NONE);
        h.type_text("Q");
        assert_eq!(h.texts(), ["alphaQbravo"]);
    }

    #[test]
    fn individual_operations_restore_order_focus_and_caret_with_one_undo() {
        let mut h = Harness::new(
            "t",
            &[
                (BlockKind::Paragraph, "a"),
                (BlockKind::Paragraph, "alpha"),
                (BlockKind::Paragraph, "b"),
            ],
        );
        h.caret_in(1, 5);
        let id = h.id(1);
        for (key, modifiers) in [
            (Key::D, Modifiers::COMMAND),
            (Key::ArrowUp, Modifiers::COMMAND | Modifiers::SHIFT),
            (Key::ArrowDown, Modifiers::COMMAND | Modifiers::SHIFT),
        ] {
            let count = h.app.history.undo.len();
            h.key(key, modifiers);
            assert_eq!(h.app.history.undo.len(), count + 1);
            h.app.undo();
            h.idle();
            assert_eq!(h.texts(), ["a", "alpha", "b"]);
            assert_eq!(h.app.focus, Focus::Block(id));
            assert_eq!(h.app.cursor_range_for(&h.ctx, id), Some((5, 5)));
        }
        h.caret_in(2, 1);
        let count = h.app.history.undo.len();
        h.key(Key::ArrowDown, Modifiers::COMMAND | Modifiers::SHIFT);
        assert_eq!(h.app.history.undo.len(), count);
        assert_eq!(h.texts(), ["a", "alpha", "b"]);
    }

    #[test]
    fn duplicate_range_indices_metadata_and_single_undo() {
        for (lo, hi) in [(0, 0), (0, 1), (1, 2), (2, 2)] {
            let mut h = Harness::new(
                "t",
                &[
                    (BlockKind::Todo, "á"),
                    (BlockKind::Code, "beta"),
                    (BlockKind::Divider, ""),
                ],
            );
            h.app.page.blocks[0].checked = true;
            h.app.page.blocks[0].indent = 2;
            h.app.page.blocks[1].lang = "rust".into();
            let original = h.app.page.blocks.clone();
            h.caret_in(lo, 0);
            h.app.block_selection = Some((h.id(hi), h.id(lo)));
            let count = h.app.history.undo.len();
            h.key(Key::D, Modifiers::COMMAND);
            assert_eq!(h.app.history.undo.len(), count + 1);
            assert_eq!(h.app.page.blocks.len(), 3 + hi - lo + 1);
            for (offset, source) in original[lo..=hi].iter().enumerate() {
                let copy = &h.app.page.blocks[hi + 1 + offset];
                let mut expected = source.clone();
                expected.id = copy.id;
                assert_eq!(*copy, expected);
                assert_ne!(copy.id, source.id);
            }
            let last = hi + 1 + hi - lo;
            assert_eq!(h.app.focus, Focus::Block(h.id(last)));
            assert_eq!(
                h.app.cursors.get(&h.id(last)).copied(),
                Some((
                    original[hi].text.chars().count(),
                    original[hi].text.chars().count()
                ))
            );
            h.app.undo();
            assert_eq!(h.app.page.blocks, original);
        }
    }

    #[test]
    fn move_range_indices_limits_and_single_undo() {
        for (lo, hi, down, expected) in [
            (1, 1, false, vec!["b", "a", "c", "d"]),
            (1, 2, false, vec!["b", "c", "a", "d"]),
            (1, 2, true, vec!["a", "d", "b", "c"]),
            (0, 1, false, vec!["a", "b", "c", "d"]),
            (2, 3, true, vec!["a", "b", "c", "d"]),
        ] {
            let mut h = Harness::new(
                "t",
                &[
                    (BlockKind::Paragraph, "a"),
                    (BlockKind::Paragraph, "b"),
                    (BlockKind::Paragraph, "c"),
                    (BlockKind::Paragraph, "d"),
                ],
            );
            h.caret_in(lo, 1);
            h.app.block_selection = Some((h.id(hi), h.id(lo)));
            let selection = h.app.block_selection;
            let count = h.app.history.undo.len();
            h.key(
                if down { Key::ArrowDown } else { Key::ArrowUp },
                Modifiers::COMMAND | Modifiers::SHIFT,
            );
            assert_eq!(h.texts(), expected);
            assert_eq!(h.app.block_selection, selection);
            let moved = expected != vec!["a", "b", "c", "d"];
            assert_eq!(h.app.history.undo.len(), count + usize::from(moved));
            if moved {
                h.app.undo();
                assert_eq!(h.texts(), ["a", "b", "c", "d"]);
            }
        }
    }

    #[test]
    fn ctrl_d_duplicates_focused_blocks_and_restores_native_caret() {
        for kind in [
            BlockKind::Paragraph,
            BlockKind::Code,
            BlockKind::Todo,
            BlockKind::Bullet,
            BlockKind::Divider,
        ] {
            let text = if kind == BlockKind::Divider {
                ""
            } else {
                "álpha"
            };
            let mut h = Harness::new("t", &[(kind, text), (BlockKind::Paragraph, "delta")]);
            h.caret_in(0, 2);
            assert!(h.app.block_selection.is_none());
            let original = h.app.page.blocks.clone();
            let count = h.app.history.undo.len();
            h.key(Key::D, Modifiers::COMMAND);
            assert_eq!(h.texts(), [text, text, "delta"]);
            assert_eq!(h.app.page.blocks[1].kind, kind);
            assert_eq!(h.app.focus, Focus::Block(h.id(1)));
            assert_eq!(h.app.history.undo.len(), count + 1);
            if kind.accepts_text() {
                let end = text.chars().count();
                assert_eq!(h.app.cursor_range_for(&h.ctx, h.id(1)), Some((end, end)));
            }
            h.key(Key::Z, Modifiers::COMMAND);
            assert_eq!(h.app.page.blocks, original);

            h.key(Key::D, Modifiers::COMMAND);
            if kind.accepts_text() {
                h.type_text("Q");
                assert_eq!(h.texts(), [text, &format!("{text}Q"), "delta"]);
            }
        }
    }

    #[test]
    fn ctrl_d_is_left_for_contexts_outside_the_editor() {
        for focus in [Focus::Title, Focus::None] {
            let mut h = Harness::new("t", &[(BlockKind::Paragraph, "alpha")]);
            h.app.focus = focus;
            let _ = h.ctx.run_ui(
                RawInput {
                    events: vec![Event::Key {
                        key: Key::D,
                        physical_key: None,
                        pressed: true,
                        repeat: false,
                        modifiers: Modifiers::COMMAND,
                    }],
                    ..Default::default()
                },
                |ui| {
                    let ctx = ui.ctx();
                    h.app.handle_keys(ctx);
                    assert!(ctx.input_mut(|input| input.consume_key(Modifiers::COMMAND, Key::D)));
                },
            );
            assert_eq!(h.texts(), ["alpha"]);
        }
    }

    #[test]
    fn left_margin_click_focuses_block_at_offset_zero() {
        let mut h = Harness::new(
            "t",
            &[
                (BlockKind::Paragraph, "alpha one"),
                (BlockKind::Paragraph, "bravo two"),
            ],
        );
        let id1 = h.id(1);
        let row_rect = h.app.block_rects[&id1];
        let y = row_rect.center().y;

        // Click in the gutter/margin between column_left and TextEdit.
        h.click(pos2(row_rect.left() + 10.0, y));
        assert_eq!(h.app.focus, Focus::Block(id1));
        h.type_text("Q");
        assert_eq!(h.texts(), ["alpha one", "Qbravo two"]);

        // Click in the outer left margin (to the left of the hover handles).
        h.caret_in(0, 2);
        h.click(pos2(10.0, y));
        assert_eq!(h.app.focus, Focus::Block(id1));
        h.type_text("R");
        assert_eq!(h.texts(), ["alpha one", "RQbravo two"]);
    }

    #[test]
    fn clicking_inside_text_keeps_pointer_caret_position() {
        let mut h = Harness::new(
            "t",
            &[
                (BlockKind::Paragraph, "alpha one"),
                (BlockKind::Paragraph, "bravo two"),
            ],
        );
        let id1 = h.id(1);
        let (galley, galley_pos) = h.app.block_galleys[&id1].clone();
        let x = galley_pos.x + caret_x(&galley, CCursor::new(5));
        let y = galley_pos.y + galley.rows[0].rect().center().y;
        h.click(pos2(x, y));
        assert_eq!(h.app.focus, Focus::Block(id1));
        h.type_text("Q");
        assert_eq!(h.texts(), ["alpha one", "bravoQ two"]);
    }

    #[test]
    fn clicking_hover_handles_does_not_focus_block_or_move_caret() {
        let mut h = Harness::new(
            "t",
            &[
                (BlockKind::Paragraph, "alpha one"),
                (BlockKind::Paragraph, "bravo two"),
            ],
        );
        h.caret_in(0, 3);
        let id1 = h.id(1);
        let row_rect = h.app.block_rects[&id1];

        // Click on the grip handle (column_left - 46..26, top + 1..21).
        let grip_pos = pos2(row_rect.left() - 36.0, row_rect.top() + 10.0);
        let actions = h.click(grip_pos);
        assert!(
            actions
                .iter()
                .any(|action| matches!(action, Action::OpenBlockMenu(id, _) if *id == id1)),
            "expected OpenBlockMenu for block {id1}, got {actions:?}"
        );
        assert_eq!(h.app.focus, Focus::Block(h.id(0)));

        // Click on the '+' handle (column_left - 26..6, top + 1..21).
        let plus_pos = pos2(row_rect.left() - 16.0, row_rect.top() + 10.0);
        let actions = h.click(plus_pos);
        assert!(
            actions
                .iter()
                .any(|action| matches!(action, Action::InsertBelow(id) if *id == id1)),
            "expected InsertBelow for block {id1}, got {actions:?}"
        );
        assert_eq!(h.app.focus, Focus::Block(h.id(0)));
    }

    #[test]
    fn left_margin_click_clears_block_selection() {
        let mut h = Harness::new(
            "t",
            &[
                (BlockKind::Paragraph, "alpha one"),
                (BlockKind::Paragraph, "bravo two"),
            ],
        );
        h.caret_in(0, 1);
        h.key(Key::Escape, Modifiers::NONE);
        assert_eq!(h.app.block_selection, Some((h.id(0), h.id(0))));

        let id1 = h.id(1);
        let row_rect = h.app.block_rects[&id1];
        h.click(pos2(row_rect.left() + 10.0, row_rect.center().y));
        assert_eq!(h.app.block_selection, None);
        assert_eq!(h.app.focus, Focus::Block(id1));
        h.type_text("Q");
        assert_eq!(h.texts(), ["alpha one", "Qbravo two"]);
    }

    #[test]
    fn bullet_style_maps_levels_0_to_6_with_zoom_and_fade() {
        for mode in [crate::theme::Mode::Light, crate::theme::Mode::Dark] {
            let p = crate::theme::palette(mode);
            let zoom = 1.5;

            let s0 = bullet_style(0, false, zoom, &p);
            let s1 = bullet_style(1, false, zoom, &p);
            let s2 = bullet_style(2, false, zoom, &p);
            let s3 = bullet_style(3, false, zoom, &p);
            let s4 = bullet_style(4, false, zoom, &p);
            let s5 = bullet_style(5, false, zoom, &p);
            let s6 = bullet_style(6, false, zoom, &p);

            assert_eq!(s0.shape, BulletShape::FilledCircle { radius: 3.2 * zoom });
            assert_eq!(
                s1.shape,
                BulletShape::HollowCircle {
                    radius: 3.0 * zoom,
                    stroke: 1.2 * zoom,
                }
            );
            assert_eq!(s2.shape, BulletShape::FilledSquare { side: 5.4 * zoom });
            assert_eq!(
                s3.shape,
                BulletShape::Dash {
                    width: 6.0 * zoom,
                    thickness: 1.2 * zoom,
                }
            );
            // Levels 4..=6 cycle shapes via indent % 4.
            assert_eq!(s4.shape, s0.shape);
            assert_eq!(s5.shape, s1.shape);
            assert_eq!(s6.shape, s2.shape);

            // Levels 0..=3 keep full palette text color.
            for style in [s0, s1, s2, s3] {
                assert_eq!(style.color, p.text);
            }

            // Levels 4..=6 move strictly monotonically from p.text toward p.faint.
            let dist = |a: Color32, b: Color32| -> i32 {
                (a.r() as i32 - b.r() as i32).abs()
                    + (a.g() as i32 - b.g() as i32).abs()
                    + (a.b() as i32 - b.b() as i32).abs()
            };
            assert!(dist(s4.color, p.faint) < dist(p.text, p.faint));
            assert!(dist(s5.color, p.faint) < dist(s4.color, p.faint));
            assert_eq!(s6.color, p.faint);
            assert_ne!(s4.color, p.text);
            assert_ne!(s4.color, s5.color);
            assert_ne!(s5.color, s6.color);

            // Checked bullets always use p.faint regardless of nesting level.
            for indent in 0..=6 {
                let checked = bullet_style(indent, true, zoom, &p);
                assert_eq!(checked.color, p.faint);
            }
        }
    }

    #[test]
    fn numbered_marker_cycles_levels_and_wraps_letters_mod_26() {
        // Level 0 (and 3, 6): arabic numerals.
        for indent in [0, 3, 6] {
            assert_eq!(numbered_marker(1, indent), "1.");
            assert_eq!(numbered_marker(26, indent), "26.");
            assert_eq!(numbered_marker(27, indent), "27.");
        }

        // Level 1 (and 4): lowercase letters, wrapping mod 26 without panic.
        for indent in [1, 4] {
            assert_eq!(numbered_marker(1, indent), "a.");
            assert_eq!(numbered_marker(2, indent), "b.");
            assert_eq!(numbered_marker(26, indent), "z.");
            assert_eq!(numbered_marker(27, indent), "a.");
            assert_eq!(numbered_marker(28, indent), "b.");
            assert_eq!(numbered_marker(52, indent), "z.");
            assert_eq!(numbered_marker(53, indent), "a.");
            assert_eq!(numbered_marker(0, indent), "a.");
        }

        // Level 2 (and 5): lowercase roman numerals.
        for indent in [2, 5] {
            assert_eq!(numbered_marker(1, indent), "i.");
            assert_eq!(numbered_marker(2, indent), "ii.");
            assert_eq!(numbered_marker(3, indent), "iii.");
            assert_eq!(numbered_marker(4, indent), "iv.");
            assert_eq!(numbered_marker(9, indent), "ix.");
            assert_eq!(numbered_marker(10, indent), "x.");
            assert_eq!(numbered_marker(26, indent), "xxvi.");
            assert_eq!(numbered_marker(27, indent), "xxvii.");
        }
    }

    #[test]
    fn numbered_list_continues_after_nested_item() {
        let mut h = Harness::new(
            "t",
            &[
                (BlockKind::Numbered, "um"),
                (BlockKind::Numbered, "sub"),
                (BlockKind::Numbered, "dois"),
                (BlockKind::Numbered, "tres"),
                (BlockKind::Numbered, "quatro"),
            ],
        );
        let indents = [0u8, 1, 0, 0, 0];
        for (block, indent) in h.app.page.blocks.iter_mut().zip(indents) {
            block.indent = indent;
        }
        let numbers: Vec<usize> = (0..h.app.page.blocks.len())
            .map(|index| h.app.list_number(index))
            .collect();
        assert_eq!(numbers, [1, 1, 2, 3, 4]);
        let markers: Vec<String> = numbers
            .iter()
            .zip(indents)
            .map(|(&number, indent)| numbered_marker(number, indent))
            .collect();
        assert_eq!(markers, ["1.", "a.", "2.", "3.", "4."]);
    }

    #[test]
    fn nested_numbered_item_starts_at_one_without_inheriting_parent_count() {
        let mut h = Harness::new(
            "t",
            &[
                (BlockKind::Numbered, "um"),
                (BlockKind::Numbered, "dois"),
                (BlockKind::Numbered, "sub"),
                (BlockKind::Numbered, "tres"),
                (BlockKind::Numbered, "quatro"),
            ],
        );
        for (block, indent) in h.app.page.blocks.iter_mut().zip([0u8, 0, 1, 0, 0]) {
            block.indent = indent;
        }
        let numbers: Vec<usize> = (0..h.app.page.blocks.len())
            .map(|index| h.app.list_number(index))
            .collect();
        assert_eq!(numbers, [1, 2, 1, 3, 4]);
        assert_eq!(numbered_marker(numbers[2], 1), "a.");
    }

    #[test]
    fn paragraph_between_numbered_items_resets_count() {
        let h = Harness::new(
            "t",
            &[
                (BlockKind::Numbered, "um"),
                (BlockKind::Numbered, "dois"),
                (BlockKind::Paragraph, "quebra"),
                (BlockKind::Numbered, "outro"),
            ],
        );
        let numbers: Vec<usize> = h
            .app
            .page
            .blocks
            .iter()
            .enumerate()
            .filter(|(_, block)| block.kind == BlockKind::Numbered)
            .map(|(index, _)| h.app.list_number(index))
            .collect();
        assert_eq!(numbers, [1, 2, 1]);
        let after_paragraph = numbers[2];
        assert_eq!(numbered_marker(after_paragraph, 0), "1.");
    }

    #[test]
    fn todo_opacity_fades_only_at_level_4_and_above() {
        for indent in 0..=3 {
            assert_eq!(todo_opacity(indent), 1.0);
        }
        assert!(todo_opacity(4) < 1.0);
        assert!(todo_opacity(5) < todo_opacity(4));
        assert!(todo_opacity(6) < todo_opacity(5));
        assert!(todo_opacity(6) > 0.0);
    }

    #[test]
    fn bullet_tab_shift_tab_and_typing_preserve_behavior() {
        let mut h = Harness::new(
            "t",
            &[
                (BlockKind::Bullet, "zero"),
                (BlockKind::Bullet, "one"),
                (BlockKind::Bullet, "two"),
                (BlockKind::Bullet, "three"),
            ],
        );
        h.caret_in(1, 3);
        h.key(Key::Tab, Modifiers::NONE);
        h.type_text("!");
        h.caret_in(2, 3);
        h.key(Key::Tab, Modifiers::NONE);
        h.key(Key::Tab, Modifiers::NONE);
        h.caret_in(3, 5);
        h.key(Key::Tab, Modifiers::NONE);
        h.key(Key::Tab, Modifiers::NONE);
        h.key(Key::Tab, Modifiers::NONE);

        let indents: Vec<u8> = h.app.page.blocks.iter().map(|b| b.indent).collect();
        assert_eq!(indents, [0, 1, 2, 3]);
        assert_eq!(h.texts(), ["zero", "one!", "two", "three"]);

        h.key(Key::Tab, Modifiers::SHIFT);
        assert_eq!(h.app.page.blocks[3].indent, 2);
    }

    #[test]
    fn inline_shortcut_modifier_matching_ignores_only_alt() {
        for mods in [
            Modifiers::COMMAND,
            Modifiers::CTRL,
            Modifiers::CTRL | Modifiers::COMMAND,
            Modifiers::CTRL | Modifiers::ALT,
            Modifiers::COMMAND | Modifiers::ALT,
            Modifiers::CTRL | Modifiers::COMMAND | Modifiers::ALT,
        ] {
            assert!(inline_shortcut_matches(mods, false), "{mods:?}");
            assert!(!inline_shortcut_matches(mods, true), "{mods:?}");
        }

        for mods in [
            Modifiers::COMMAND | Modifiers::SHIFT,
            Modifiers::CTRL | Modifiers::SHIFT,
            Modifiers::CTRL | Modifiers::COMMAND | Modifiers::SHIFT,
            Modifiers::CTRL | Modifiers::ALT | Modifiers::SHIFT,
            Modifiers::COMMAND | Modifiers::ALT | Modifiers::SHIFT,
            Modifiers::CTRL | Modifiers::COMMAND | Modifiers::ALT | Modifiers::SHIFT,
        ] {
            assert!(inline_shortcut_matches(mods, true), "{mods:?}");
            assert!(!inline_shortcut_matches(mods, false), "{mods:?}");
        }

        for mods in [
            Modifiers::NONE,
            Modifiers::ALT,
            Modifiers::SHIFT,
            Modifiers::ALT | Modifiers::SHIFT,
        ] {
            assert!(!inline_shortcut_matches(mods, false), "{mods:?}");
            assert!(!inline_shortcut_matches(mods, true), "{mods:?}");
        }
    }

    #[test]
    fn inline_shortcuts_format_cross_block_text_span_and_keep_selection() {
        let mut h = Harness::new(
            "t",
            &[
                (BlockKind::Paragraph, "alpha one"),
                (BlockKind::Paragraph, "beta two"),
            ],
        );
        h.app.activate_span(
            &h.ctx,
            TextSpan {
                anchor: (0, 2),
                head: (1, 4),
            },
        );
        h.idle();

        h.key(Key::B, Modifiers::COMMAND);
        assert_eq!(h.texts(), ["al**pha one**", "**beta** two"]);
        assert_eq!(h.app.text_span.unwrap().ordered(), ((0, 4), (1, 6)));
        assert_eq!(h.app.focus, Focus::None);

        let mut italic = Harness::new(
            "t",
            &[
                (BlockKind::Paragraph, "alpha one"),
                (BlockKind::Paragraph, "beta two"),
            ],
        );
        italic.app.activate_span(
            &italic.ctx,
            TextSpan {
                anchor: (0, 2),
                head: (1, 4),
            },
        );
        italic.idle();

        italic.key(Key::I, Modifiers::COMMAND);
        assert_eq!(italic.texts(), ["al*pha one*", "*beta* two"]);
        assert_eq!(italic.app.text_span.unwrap().ordered(), ((0, 3), (1, 5)));
        assert_eq!(italic.app.focus, Focus::None);

        for (key, mods, expected_a, expected_b, expected_span) in [
            (
                Key::E,
                Modifiers::COMMAND,
                "al`pha one`",
                "`beta` two",
                ((0, 3), (1, 5)),
            ),
            (
                Key::S,
                Modifiers::COMMAND | Modifiers::SHIFT,
                "al~~pha one~~",
                "~~beta~~ two",
                ((0, 4), (1, 6)),
            ),
            (
                Key::K,
                Modifiers::COMMAND | Modifiers::SHIFT,
                "al[pha one](https://)",
                "[beta](https://) two",
                ((0, 3), (1, 5)),
            ),
        ] {
            let mut h = Harness::new(
                "t",
                &[
                    (BlockKind::Paragraph, "alpha one"),
                    (BlockKind::Paragraph, "beta two"),
                ],
            );
            h.app.activate_span(
                &h.ctx,
                TextSpan {
                    anchor: (0, 2),
                    head: (1, 4),
                },
            );
            h.idle();
            h.key(key, mods);
            assert_eq!(h.texts(), [expected_a, expected_b]);
            assert_eq!(h.app.text_span.unwrap().ordered(), expected_span);
            assert_eq!(h.app.focus, Focus::None);
        }
    }

    #[test]
    fn inline_shortcuts_format_block_selection_from_shift_down() {
        let mut h = Harness::new(
            "t",
            &[
                (BlockKind::Paragraph, "alpha one"),
                (BlockKind::Paragraph, "beta two"),
                (BlockKind::Paragraph, "gamma three"),
            ],
        );
        h.click_in(0, 2);
        h.key(Key::ArrowDown, Modifiers::SHIFT);
        h.key(Key::ArrowDown, Modifiers::SHIFT);
        assert_eq!(h.app.block_selection, Some((h.id(0), h.id(1))));

        h.key(Key::B, Modifiers::COMMAND);
        assert_eq!(h.texts(), ["**alpha one**", "**beta two**", "gamma three"]);
        assert_eq!(h.app.block_selection, Some((h.id(0), h.id(1))));
        assert_eq!(h.app.focus, Focus::None);

        // Second Ctrl+B toggles bold off on both selected blocks, keeping selection.
        h.key(Key::B, Modifiers::COMMAND);
        assert_eq!(h.texts(), ["alpha one", "beta two", "gamma three"]);
        assert_eq!(h.app.block_selection, Some((h.id(0), h.id(1))));

        // Ctrl+I wraps both selected blocks in italic.
        h.key(Key::I, Modifiers::COMMAND);
        assert_eq!(h.texts(), ["*alpha one*", "*beta two*", "gamma three"]);
        assert_eq!(h.app.block_selection, Some((h.id(0), h.id(1))));
    }

    #[test]
    fn inline_shortcuts_accept_altgr_ctrl_alt_without_weakening_other_shortcuts() {
        let mut h = Harness::new("t", &[(BlockKind::Paragraph, "alpha one")]);
        h.click_in(0, 0);
        h.app.pending = Some(PendingFocus {
            target: Focus::Block(h.id(0)),
            range: Some((2, 9)),
            select_all: false,
        });
        h.idle();

        // AltGr on ABNT2 arrives as Ctrl+Alt and may also carry a composed Text event.
        h.frame(vec![
            Event::Key {
                key: Key::B,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: Modifiers::CTRL | Modifiers::ALT,
            },
            Event::Text("“".to_owned()),
        ]);
        h.idle();
        assert_eq!(h.texts(), ["al**pha one**"]);

        // Ctrl+Alt+Shift+S applies strikethrough.
        h.key(
            Key::S,
            Modifiers::CTRL | Modifiers::COMMAND | Modifiers::ALT | Modifiers::SHIFT,
        );
        assert_eq!(h.texts(), ["al**~~pha one~~**"]);

        // Accidental Shift on B does NOT match Ctrl+B; plain Alt+B does NOT match either.
        h.key(Key::B, Modifiers::COMMAND | Modifiers::SHIFT);
        h.key(Key::B, Modifiers::ALT);
        assert_eq!(h.texts(), ["al**~~pha one~~**"]);

        // Other shortcuts keep exact modifier matching: Ctrl+1 != Ctrl+Alt+1.
        h.key(Key::Num1, Modifiers::COMMAND);
        assert_eq!(h.app.page.blocks[0].kind, BlockKind::Paragraph);
        h.key(Key::Num1, Modifiers::COMMAND | Modifiers::ALT);
        assert_eq!(h.app.page.blocks[0].kind, BlockKind::Heading1);

        // AltGr Ctrl+Alt+B on a cross-block span formats both blocks and does not replace text.
        let mut span = Harness::new(
            "t",
            &[
                (BlockKind::Paragraph, "alpha one"),
                (BlockKind::Paragraph, "beta two"),
            ],
        );
        span.app.activate_span(
            &span.ctx,
            TextSpan {
                anchor: (0, 2),
                head: (1, 4),
            },
        );
        span.idle();
        span.frame(vec![
            Event::Key {
                key: Key::B,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: Modifiers::CTRL | Modifiers::ALT,
            },
            Event::Text("“".to_owned()),
        ]);
        span.idle();
        assert_eq!(span.texts(), ["al**pha one**", "**beta** two"]);
        assert_eq!(span.app.text_span.unwrap().ordered(), ((0, 4), (1, 6)));
    }

    #[test]
    fn inline_shortcuts_preserve_single_block_caret_title_and_search_overlay() {
        // Cases A & B: single-block selection Ctrl+B and Ctrl+I.
        for (key, expected) in [(Key::B, "al**pha one**"), (Key::I, "al*pha one*")] {
            let mut h = Harness::new("t", &[(BlockKind::Paragraph, "alpha one")]);
            h.click_in(0, 0);
            h.app.pending = Some(PendingFocus {
                target: Focus::Block(h.id(0)),
                range: Some((2, 9)),
                select_all: false,
            });
            h.idle();
            h.key(key, Modifiers::COMMAND);
            assert_eq!(h.texts(), [expected]);
        }

        // Case C: no selection, caret in the middle, Ctrl+B.
        let mut caret = Harness::new("t", &[(BlockKind::Paragraph, "alpha one")]);
        caret.click_in(0, 5);
        caret.key(Key::B, Modifiers::COMMAND);
        assert_eq!(caret.texts(), ["alpha**** one"]);

        // Case E: title focused, Ctrl+B / Ctrl+Alt+B is a no-op.
        let mut title = Harness::new("titulo", &[(BlockKind::Paragraph, "alpha one")]);
        title.app.focus_title(3);
        title.idle();
        title.key(Key::B, Modifiers::COMMAND);
        title.key(Key::B, Modifiers::CTRL | Modifiers::ALT);
        assert_eq!(title.app.page.meta.title, "titulo");
        assert_eq!(title.texts(), ["alpha one"]);

        // Case F: search overlay open (Ctrl+K), Ctrl+B / Ctrl+Alt+B does not leak to editor.
        let mut search = Harness::new("t", &[(BlockKind::Paragraph, "alpha one")]);
        search.click_in(0, 5);
        search.key(Key::K, Modifiers::COMMAND);
        assert!(search.app.search.open);
        search.key(Key::B, Modifiers::COMMAND);
        search.key(Key::B, Modifiers::CTRL | Modifiers::ALT);
        assert_eq!(search.texts(), ["alpha one"]);
    }

    #[test]
    fn editor_tracks_and_restores_page_scroll_offset() {
        let texts: Vec<String> = (0..60).map(|i| format!("paragrafo {i:02}")).collect();
        let blocks: Vec<_> = texts
            .iter()
            .map(|t| (BlockKind::Paragraph, t.as_str()))
            .collect();
        let mut h = Harness::new("nota longa", &blocks);
        h.app.current = Some(42);
        h.idle();
        assert_eq!(h.app.editor_scroll_offset, 0.0);

        for _ in 0..2 {
            h.key(Key::PageDown, Modifiers::NONE);
            h.idle();
        }
        let saved = h.app.editor_scroll_offset;
        assert!(saved > 200.0, "expected scrolled offset, got {saved}");

        // Simulate reopening on a brand-new egui context with the saved offset.
        let mut h2 = Harness::new("nota longa", &blocks);
        h2.app.current = Some(42);
        h2.app.reset_scroll = true;
        h2.app.page_scroll_restore = Some(saved);
        h2.idle();
        assert_eq!(h2.app.page_scroll_restore, None);
        assert!(
            (h2.app.editor_scroll_offset - saved).abs() < 2.0,
            "first frame restored to {}, expected ~{saved}",
            h2.app.editor_scroll_offset
        );
        // Must stick on subsequent frames without re-applying.
        h2.idle();
        assert!(
            (h2.app.editor_scroll_offset - saved).abs() < 2.0,
            "second frame drifted to {}, expected ~{saved}",
            h2.app.editor_scroll_offset
        );
        // Normal scrolling continues to work after restore.
        h2.key(Key::PageDown, Modifiers::NONE);
        h2.idle();
        assert!(
            h2.app.editor_scroll_offset > saved + 50.0,
            "PageDown after restore failed: {} <= {}",
            h2.app.editor_scroll_offset,
            saved
        );
    }

    #[test]
    fn scroll_to_takes_precedence_over_page_scroll_restore() {
        let texts: Vec<String> = (0..60).map(|i| format!("paragrafo {i:02}")).collect();
        let blocks: Vec<_> = texts
            .iter()
            .map(|t| (BlockKind::Paragraph, t.as_str()))
            .collect();
        let mut h = Harness::new("nota longa", &blocks);
        h.app.current = Some(7);
        let first = h.id(0);
        h.app.reset_scroll = true;
        h.app.page_scroll_restore = Some(600.0);
        h.app.focus = Focus::Block(first);
        h.app.scroll_to = Some(first);
        h.idle();
        h.idle();
        assert_eq!(h.app.page_scroll_restore, None);
        assert_eq!(h.app.scroll_to, None);
        let viewport: Rect = h.ctx.data(|d| d.get_temp(editor_viewport_id())).unwrap();
        let rect = h.app.block_rects[&first];
        assert!(
            viewport.contains_rect(rect),
            "scroll_to target {rect:?} must be visible in {viewport:?}"
        );
    }
}
