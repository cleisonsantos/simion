//! Application state, actions and the main frame loop.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc::{self, TryRecvError};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use eframe::egui::{
    self, Align, Button, CentralPanel, Context, Frame, Key, Layout, Margin, Modifiers, Panel, Pos2,
    ProgressBar, Rect, RichText, Ui, ViewportCommand,
};

use crate::images;
use crate::markdown;
use crate::model::{Block, BlockKind, IdGen, Page, PageId, PageMeta};
use crate::search::SearchState;
use crate::spell::EditorSpell;
use crate::store::{Store, TrashPage, export_dir, unix_now};
use crate::theme::{self, Mode, Palette, palette};
use crate::updater::{self, ApplyOutcome, Release, UpdateMsg, UpdateState, UpdateStatus};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Focus {
    #[default]
    None,
    Title,
    Block(u64),
}

#[derive(Clone, Debug, Default)]
pub struct PendingFocus {
    pub target: Focus,
    /// Character range to select once focused.
    pub range: Option<(usize, usize)>,
    pub select_all: bool,
}

#[derive(Clone, Debug)]
pub struct SlashState {
    pub block: u64,
    /// Character index of the `/`.
    pub start: usize,
    pub query: String,
    pub selected: usize,
}

#[derive(Clone, Debug)]
pub struct Toast {
    pub text: String,
    pub until: f64,
}

#[derive(Debug)]
pub enum Action {
    BlockContext(crate::editor::BlockContextAction),
    SelectPage(PageId),
    OpenSearchHit(crate::store::SearchHit),
    NewPage {
        parent: Option<PageId>,
    },
    NewFolder {
        parent: Option<PageId>,
    },
    MovePage {
        id: PageId,
        parent: Option<PageId>,
        index: usize,
    },
    AskDelete(PageId),
    DeletePage(PageId),
    OpenTrash,
    CloseTrash,
    RestorePage(PageId),
    AskPurge(PageId),
    PurgePage(PageId),
    DuplicatePage(PageId),
    FocusTitle,
    ToggleFavorite(PageId),
    ToggleCollapsed(PageId),
    ToggleSidebar,
    ToggleSidebarOrder,
    ToggleFormatBar,
    ToggleTheme,
    OpenSearch,
    OpenShortcuts,
    OpenMarkdown,
    OpenHistory,
    CloseHistory,
    RestoreRevision(i64),
    OpenSettings,
    CloseSettings,
    SetTheme(Mode),
    SetZoom(f32),
    SetAutoUpdate(bool),
    SetSpellEnabled(bool),
    AddSpellWord(String),
    SaveNow,
    CopyText(String),
    /// Abre um caminho ou URL com o programa padrão do sistema.
    OpenExternal(String),
    CheckUpdates,
    StartDownload,
    ApplyUpdate,
    /// Reabre o executável atual depois do instalador de pacote.
    Relaunch,
    DismissUpdate,
    ExportMarkdown(PageId),
    CopyMarkdown(PageId),
    OpenPageMenu(PageId, Pos2),
    OpenEmojiPicker(Pos2),
    SetPageIcon(String),
    ToggleTodo(u64),
    InsertBelow(u64),
    OpenBlockMenu(u64, Pos2),
    Transform(u64, BlockKind),
    OpenCodeLangMenu(u64, Pos2),
    SetBlockLang(u64, String),
    DuplicateBlock(u64),
    DeleteBlock(u64),
    MoveBlock(u64, i32),
    CopyBlock(u64),
    CopyImage(u64),
    OpenImageViewer(u64),
    StartReplaceImage(u64),
    FocusBlock {
        id: u64,
        range: (usize, usize),
    },
}

pub struct App {
    pub store: Option<Store>,
    pub fatal: Option<String>,

    pub now: f64,
    pub mode: Mode,
    pub zoom: f32,
    pub theme_applied: Option<(Mode, u32)>,
    pub palette: Palette,
    pub(crate) spell: EditorSpell,
    pub(crate) spell_menu: Option<crate::editor::SpellMenu>,

    pub pages: Vec<PageMeta>,
    pub page: Page,
    pub current: Option<PageId>,
    pub collapsed: HashSet<PageId>,
    pub sidebar_recent: bool,
    pub absolute_edit_date: Option<bool>,
    pub drag_page: Option<PageId>,
    /// Row the sidebar should scroll into view on the next frame.
    pub sidebar_scroll_to: Option<PageId>,
    /// Movimentos de pagina para Ctrl+Z / Ctrl+Shift+Z na barra lateral.
    pub page_moves: PageMoveHistory,

    pub ids: IdGen,
    pub dirty: bool,
    pub last_edit: f64,
    pub last_save: f64,
    pub saved_flash: f64,
    pub revision_pending: bool,
    pub revision_due_at: f64,

    pub focus: Focus,
    pub pending: Option<PendingFocus>,
    pub cursors: HashMap<u64, (usize, usize)>,
    pub block_rows: HashMap<u64, usize>,
    pub block_heights: HashMap<u64, f32>,
    /// Dimensions of the assets owned by the current page.
    pub asset_sizes: HashMap<u64, (u32, u32)>,
    /// Image textures decoded lazily on the first frame they are visible.
    pub textures: HashMap<u64, egui::TextureHandle>,
    /// Assets that failed to load/decode; retried only after reopening the page.
    pub broken_assets: HashSet<u64>,
    pub block_rects: HashMap<u64, Rect>,
    /// Last laid-out text of each visible block and where it was drawn
    /// (screen space), for ↑/↓ by visual row.
    pub block_galleys: HashMap<u64, (Arc<egui::Galley>, Pos2)>,
    pub title_galley: Option<(Arc<egui::Galley>, Pos2)>,
    /// Caret of the title field: (primary, secondary) char indices.
    pub title_cursor: Option<(usize, usize)>,
    pub hover_block: Option<u64>,
    /// Blocks selected with Shift+↑/↓: (anchor, extent) block ids.
    pub block_selection: Option<(u64, u64)>,
    pub text_span: Option<crate::editor::TextSpan>,
    pub text_anchor: Option<(usize, usize)>,
    pub text_dragging: bool,
    pub native_drag_origin: Option<(usize, usize)>,

    pub slash: Option<SlashState>,
    pub block_menu: Option<(u64, Pos2)>,
    pub block_menu_transform: bool,
    /// Language picker of a code block: (block id, anchor).
    pub code_lang_menu: Option<(u64, Pos2)>,
    pub code_lang_query: String,
    pub code_lang_selected: usize,
    pub code_lang_focus: bool,
    pub page_menu: Option<(PageId, Pos2)>,
    pub emoji_picker: Option<Pos2>,
    pub emoji_query: String,
    pub emoji_category: crate::emoji_data::EmojiCategory,
    pub emoji_custom: String,
    pub emoji_focus: bool,
    pub recent_emojis: Vec<String>,

    pub sidebar_visible: bool,
    pub format_bar_visible: bool,
    /// Ultimo rect da barra lateral (coordenadas de tela), usado para saber
    /// se o ponteiro esta sobre ela nos gestos de pagina.
    pub sidebar_rect: Option<Rect>,
    pub search: SearchState,
    pub shortcuts_open: bool,
    pub markdown_open: bool,
    pub history_open: bool,
    pub history_selected: Option<i64>,
    pub history_revisions: Vec<crate::store::Revision>,
    pub history_revisions_page: Option<PageId>,
    pub settings_open: bool,
    /// Total de blocos no SQLite, recalculado ao abrir as configurações.
    pub settings_block_count: i64,
    pub confirm_delete: Option<PageId>,
    pub trash_open: bool,
    pub trash: Vec<TrashPage>,
    pub confirm_purge: Option<PageId>,
    /// Asset id shown in the full-size image modal viewer.
    pub image_viewer: Option<u64>,
    /// Image block id waiting for a `Ctrl+V` paste to replace its asset.
    pub pending_image_replace: Option<u64>,
    pub pending_image_replace_until: f64,
    /// Kept alive so X11 clipboard ownership survives after `set_image` / `set_html`.
    clipboard: Option<arboard::Clipboard>,

    pub toast: Option<Toast>,
    pub update: UpdateState,
    pub update_rx: Option<mpsc::Receiver<UpdateMsg>>,
    pub popup_guard: f64,
    pub history: History,
    pub scroll_to: Option<u64>,
    pub reset_scroll: bool,
    /// Current vertical scroll offset of the editor `ScrollArea`, updated every frame.
    pub editor_scroll_offset: f32,
    /// Saved vertical scroll offset to apply once on the next editor frame.
    pub page_scroll_restore: Option<f32>,
    pub file_hover: bool,
    pub window_title: String,
    pub pending_paste: Option<(u64, String)>,
    pub plain_paste_pending: bool,
    pub plain_paste_until: f64,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Snapshot {
    pub title: String,
    pub icon: String,
    pub blocks: Vec<Block>,
    pub focus: Focus,
    pub cursors: HashMap<u64, (usize, usize)>,
    pub title_cursor: Option<(usize, usize)>,
}

pub struct History {
    pub undo: Vec<Snapshot>,
    pub redo: Vec<Snapshot>,
    pub last: Snapshot,
    pub hash: u64,
    pub pushed_at: f64,
    pub typing: Option<Focus>,
}

const EDIT_HISTORY_LIMIT: usize = 50;
const PAGE_MOVE_HISTORY_LIMIT: usize = 50;
const REVISION_DEBOUNCE_SECS: f64 = 60.0;

/// Onde uma pagina estava: pai, `sort` gravado e posicao efetiva entre as
/// irmas. O `sort` sozinho nao basta: paginas criadas sem nenhum movimento
/// comecam em 1,2,3..., nao em 0 (ver `Store::create_page`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PageSpot {
    pub parent: Option<PageId>,
    pub sort: u32,
    pub index: usize,
}

/// Um movimento de pagina, para desfazer/refazer com `move_page`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PageMove {
    pub id: PageId,
    pub from: PageSpot,
    pub to: PageSpot,
}

#[derive(Default)]
pub struct PageMoveHistory {
    pub undo: Vec<PageMove>,
    pub redo: Vec<PageMove>,
}

impl History {
    fn new(page: &Page, now: f64) -> Self {
        Self {
            undo: Vec::new(),
            redo: Vec::new(),
            last: snapshot_of(page),
            hash: hash_page(page),
            pushed_at: now,
            typing: None,
        }
    }
}

pub fn snapshot_of(page: &Page) -> Snapshot {
    Snapshot {
        title: page.meta.title.clone(),
        icon: page.meta.icon.clone(),
        blocks: page.blocks.clone(),
        focus: Focus::None,
        cursors: HashMap::new(),
        title_cursor: None,
    }
}

pub fn hash_page(page: &Page) -> u64 {
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    use std::hash::{Hash, Hasher};
    page.meta.title.hash(&mut hasher);
    page.meta.icon.hash(&mut hasher);
    for block in &page.blocks {
        block.kind.hash(&mut hasher);
        block.text.hash(&mut hasher);
        block.checked.hash(&mut hasher);
        block.indent.hash(&mut hasher);
        block.lang.hash(&mut hasher);
        block.emoji.hash(&mut hasher);
    }
    hasher.finish()
}

/// Pontos por "linha" de rodinha. O padrão do egui (40) é mais lento que um
/// navegador na mesma tela; 64 deixa a nota na mesma velocidade de um navegador
/// sem perder a suavidade (issue #69).
pub(crate) const SCROLL_LINE_POINTS: f32 = 64.0;

/// Aplica a velocidade da rodinha no contexto. Separado de `App::new` para poder
/// ser testado sem abrir janela.
pub(crate) fn apply_scroll_speed(ctx: &egui::Context) {
    ctx.options_mut(|options| options.input_options.line_scroll_speed = SCROLL_LINE_POINTS);
}

impl App {
    pub fn new(cc: &eframe::CreationContext<'_>) -> Self {
        theme::install_fonts(&cc.egui_ctx);
        apply_scroll_speed(&cc.egui_ctx);

        let mut app = Self::blank();

        // Estado de interface que nao vive no SQLite (issue #6). O tema fica
        // de fora de proposito: ele ja persiste na tabela `settings` e e
        // restaurado em `boot`, e duplicar criaria duas fontes de verdade.
        if let Some(storage) = cc.storage {
            let zoom: Option<f32> = eframe::get_value(storage, "simion_zoom");
            app.zoom = zoom.unwrap_or(1.0).clamp(0.75, 1.6);
            app.sidebar_visible =
                eframe::get_value(storage, "simion_sidebar_visible").unwrap_or(true);
        }

        match Store::open_default() {
            Ok(store) => {
                app.store = Some(store);
                app.boot();
            }
            Err(err) => {
                app.fatal = Some(format!("{err:#}"));
            }
        }
        if app.fatal.is_none() {
            app.init_updater(&cc.egui_ctx);
        }
        app
    }

    /// App state with no store and a placeholder page.
    pub(crate) fn blank() -> Self {
        let mode = Mode::Light;
        Self {
            store: None,
            fatal: None,
            now: 0.0,
            mode,
            zoom: 1.0,
            theme_applied: None,
            palette: palette(mode),
            spell: EditorSpell::default(),
            spell_menu: None,
            pages: Vec::new(),
            page: Page::placeholder(),
            current: None,
            collapsed: HashSet::new(),
            sidebar_recent: false,
            absolute_edit_date: None,
            drag_page: None,
            sidebar_scroll_to: None,
            page_moves: PageMoveHistory::default(),
            ids: IdGen::default(),
            dirty: false,
            last_edit: 0.0,
            last_save: 0.0,
            saved_flash: 0.0,
            revision_pending: false,
            revision_due_at: 0.0,
            focus: Focus::None,
            pending: None,
            cursors: HashMap::new(),
            block_rows: HashMap::new(),
            block_heights: HashMap::new(),
            asset_sizes: HashMap::new(),
            textures: HashMap::new(),
            broken_assets: HashSet::new(),
            block_rects: HashMap::new(),
            block_galleys: HashMap::new(),
            title_galley: None,
            title_cursor: None,
            hover_block: None,
            block_selection: None,
            text_span: None,
            text_anchor: None,
            text_dragging: false,
            native_drag_origin: None,
            slash: None,
            block_menu: None,
            block_menu_transform: false,
            code_lang_menu: None,
            code_lang_query: String::new(),
            code_lang_selected: 0,
            code_lang_focus: false,
            page_menu: None,
            emoji_picker: None,
            emoji_query: String::new(),
            emoji_category: crate::emoji_data::EmojiCategory::All,
            emoji_custom: String::new(),
            emoji_focus: false,
            recent_emojis: Vec::new(),
            sidebar_visible: true,
            format_bar_visible: false,
            sidebar_rect: None,
            search: SearchState::default(),
            shortcuts_open: false,
            markdown_open: false,
            history_open: false,
            history_selected: None,
            history_revisions: Vec::new(),
            history_revisions_page: None,
            settings_open: false,
            settings_block_count: 0,
            confirm_delete: None,
            trash_open: false,
            trash: Vec::new(),
            confirm_purge: None,
            image_viewer: None,
            pending_image_replace: None,
            pending_image_replace_until: 0.0,
            clipboard: None,
            toast: None,
            update: UpdateState::default(),
            update_rx: None,
            popup_guard: 0.0,
            history: History {
                undo: Vec::new(),
                redo: Vec::new(),
                last: Snapshot {
                    title: String::new(),
                    icon: String::new(),
                    blocks: Vec::new(),
                    focus: Focus::None,
                    cursors: HashMap::new(),
                    title_cursor: None,
                },
                hash: 0,
                pushed_at: 0.0,
                typing: None,
            },
            scroll_to: None,
            reset_scroll: true,
            editor_scroll_offset: 0.0,
            page_scroll_restore: None,
            file_hover: false,
            window_title: String::new(),
            pending_paste: None,
            plain_paste_pending: false,
            plain_paste_until: 0.0,
        }
    }

    fn boot(&mut self) {
        let Some(store) = self.store.as_mut() else {
            return;
        };
        self.mode = store
            .setting("theme")
            .ok()
            .flatten()
            .map(|value| Mode::from_str(&value))
            .unwrap_or(Mode::Light);
        self.format_bar_visible =
            store.setting("format_bar").ok().flatten().as_deref() == Some("1");
        self.spell
            .set_enabled(store.setting("spell_enabled").ok().flatten().as_deref() != Some("0"));
        self.spell
            .load_user_words(store.setting("spell_user_words").ok().flatten().as_deref());
        self.search.regex = store.setting("search_regex").ok().flatten().as_deref() == Some("1");
        self.search.match_case =
            store.setting("search_match_case").ok().flatten().as_deref() == Some("1");
        self.search.whole_word =
            store.setting("search_whole_word").ok().flatten().as_deref() == Some("1");
        self.recent_emojis = crate::emoji_data::parse_recent_emojis(
            store
                .setting(crate::emoji_data::RECENT_EMOJIS_KEY)
                .ok()
                .flatten()
                .as_deref(),
        );
        self.palette = palette(self.mode);
        self.pages = store.list_pages().unwrap_or_default();

        if self.pages.is_empty() {
            let _ = store.create_page(None, "", "", unix_now());
            self.pages = store.list_pages().unwrap_or_default();
        }

        // Expandir/recolher vive em `settings.collapsed_pages`; ids que nao
        // existem mais no banco sao descartados (e limpos da tabela).
        let known: HashSet<PageId> = self.pages.iter().map(|page| page.id).collect();
        let stored =
            parse_collapsed_pages(store.setting("collapsed_pages").ok().flatten().as_deref());
        let filtered: HashSet<PageId> = stored
            .iter()
            .copied()
            .filter(|id| known.contains(id))
            .collect();
        if filtered.len() != stored.len() {
            let value = format_collapsed_pages(&filtered);
            let _ = store.set_setting("collapsed_pages", &value);
        }
        self.collapsed = filtered;
        self.sidebar_recent =
            store.setting("sidebar_order").ok().flatten().as_deref() == Some("recent");

        let saved = store
            .setting("last_page")
            .ok()
            .flatten()
            .and_then(|value| value.parse::<i64>().ok());
        let target = saved
            .filter(|id| self.pages.iter().any(|page| page.id == *id))
            .or_else(|| {
                self.pages
                    .iter()
                    .find(|page| page.parent.is_none())
                    .map(|page| page.id)
            })
            .or_else(|| self.pages.first().map(|page| page.id));

        if let Some(id) = target {
            self.load_page_from_db(id);
        }
    }

    pub fn title(&self) -> String {
        self.page.meta.display_title().to_owned()
    }

    pub fn index_of(&self, id: u64) -> Option<usize> {
        self.page.blocks.iter().position(|block| block.id == id)
    }

    /// Inserts a copy of the block right below it and puts the caret there.
    pub fn duplicate_block(&mut self, id: u64) {
        let Some(index) = self.index_of(id) else {
            return;
        };
        self.begin_change();
        let mut copy = self.page.blocks[index].clone();
        copy.id = self.ids.next();
        let copy_id = copy.id;
        let caret = copy.text.chars().count();
        self.page.blocks.insert(index + 1, copy);
        self.end_change();
        self.focus = Focus::Block(copy_id);
        self.pending = Some(PendingFocus {
            target: Focus::Block(copy_id),
            range: Some((caret, caret)),
            select_all: false,
        });
        self.scroll_to = Some(copy_id);
    }

    pub fn meta_of(&self, id: PageId) -> Option<&PageMeta> {
        self.pages.iter().find(|page| page.id == id)
    }

    pub fn children_map(&self) -> HashMap<Option<PageId>, Vec<PageId>> {
        let mut map: HashMap<Option<PageId>, Vec<PageId>> = HashMap::new();
        for page in &self.pages {
            map.entry(page.parent).or_default().push(page.id);
        }
        for list in map.values_mut() {
            list.sort_by(|a, b| {
                let a = self.meta_of(*a).unwrap();
                let b = self.meta_of(*b).unwrap();
                a.sort
                    .cmp(&b.sort)
                    .then_with(|| a.title.to_lowercase().cmp(&b.title.to_lowercase()))
            });
        }
        map
    }

    pub fn path_to(&self, id: PageId) -> Vec<PageId> {
        let mut path = Vec::new();
        let mut cursor = Some(id);
        let mut guard = 0;
        while let Some(page_id) = cursor {
            guard += 1;
            if guard > 64 {
                break;
            }
            let Some(meta) = self.meta_of(page_id) else {
                break;
            };
            path.push(meta.id);
            cursor = meta.parent;
        }
        path.reverse();
        path
    }

    fn descendants(&self, id: PageId) -> Vec<PageId> {
        let children = self.children_map();
        let mut out = Vec::new();
        let mut stack = vec![id];
        while let Some(current) = stack.pop() {
            if let Some(list) = children.get(&Some(current)) {
                for child in list {
                    out.push(*child);
                    stack.push(*child);
                }
            }
        }
        out
    }

    pub fn ensure_style(&mut self, ctx: &Context) {
        let key = (self.mode, (self.zoom * 1000.0) as u32);
        if self.theme_applied != Some(key) {
            self.palette = palette(self.mode);
            theme::apply(ctx, &self.palette, self.zoom);
            self.theme_applied = Some(key);
            self.block_heights.clear();
            self.block_rows.clear();
            self.block_galleys.clear();
        }
    }

    /// Persists the current vertical scroll offset for `id` in `settings`.
    /// Never modifies `pages`/`blocks` or `dirty`.
    fn persist_page_scroll(&mut self, id: PageId) {
        if !self.editor_scroll_offset.is_finite() {
            return;
        }
        let offset = if self.editor_scroll_offset <= 0.0 {
            0.0
        } else {
            self.editor_scroll_offset
        };
        if let Some(store) = self.store.as_mut() {
            let key = page_scroll_key(id);
            let _ = store.set_setting(&key, &offset.to_string());
        }
    }

    fn load_page_scroll(&self, id: PageId) -> Option<f32> {
        let key = page_scroll_key(id);
        let raw = self
            .store
            .as_ref()
            .and_then(|store| store.setting(&key).ok().flatten());
        parse_page_scroll(raw.as_deref())
    }

    fn load_page_from_db(&mut self, id: PageId) {
        let loaded = self
            .store
            .as_ref()
            .and_then(|store| store.load_page(id).ok().flatten());
        let Some(mut page) = loaded else {
            self.toast("Não foi possível abrir esta página");
            self.reload_pages();
            return;
        };
        if let Some(old) = self.current
            && old != id
        {
            self.persist_page_scroll(old);
        }
        let scroll_restore = self.load_page_scroll(id);
        let assets = self
            .store
            .as_ref()
            .and_then(|store| store.page_asset_sizes(id).ok())
            .unwrap_or_default();

        for block in &mut page.blocks {
            block.id = self.ids.next();
        }
        if page.blocks.is_empty() {
            page.blocks
                .push(Block::new(self.ids.next(), BlockKind::Paragraph));
            self.dirty = true;
        }

        self.current = Some(id);
        self.page = page;
        self.asset_sizes = assets
            .into_iter()
            .map(|(asset_id, width, height)| (asset_id, (width, height)))
            .collect();
        self.textures.clear();
        self.broken_assets.clear();
        self.history = History::new(&self.page, self.now);
        self.block_heights.clear();
        self.block_rows.clear();
        self.block_rects.clear();
        self.block_galleys.clear();
        self.cursors.clear();
        self.hover_block = None;
        self.block_selection = None;
        self.text_span = None;
        self.text_anchor = None;
        self.text_dragging = false;
        self.native_drag_origin = None;
        self.slash = None;
        self.block_menu = None;
        self.code_lang_menu = None;
        self.page_menu = None;
        self.close_history();
        self.image_viewer = None;
        self.pending_image_replace = None;
        self.pending_image_replace_until = 0.0;
        self.close_emoji_picker();
        self.focus = Focus::None;
        self.pending = None;
        self.scroll_to = None;
        self.reset_scroll = true;
        self.page_scroll_restore = scroll_restore;
        self.editor_scroll_offset = scroll_restore.unwrap_or(0.0);
        self.dirty = false;
        self.clear_revision_pending();
        if let Some(store) = self.store.as_mut() {
            let _ = store.set_setting("last_page", &id.to_string());
        }
        self.window_title.clear();
    }

    pub fn open_page(&mut self, id: PageId) {
        if self.current == Some(id) {
            self.pending = Some(PendingFocus {
                target: Focus::Title,
                range: None,
                select_all: false,
            });
            return;
        }
        self.save_now();
        self.load_page_from_db(id);
    }

    pub fn open_search_hit(&mut self, hit: crate::store::SearchHit) {
        self.open_page(hit.page_id);
        if self.current != Some(hit.page_id) {
            return;
        }
        self.block_selection = None;
        self.text_span = None;
        self.text_anchor = None;
        self.text_dragging = false;
        self.scroll_to = None;

        if let Some(ord) = hit.block_ord
            && let Ok(index) = usize::try_from(ord)
            && let Some(block) = self.page.blocks.get(index)
        {
            let id = block.id;
            self.focus = Focus::Block(id);
            self.pending = Some(PendingFocus {
                target: Focus::Block(id),
                range: hit.match_chars,
                select_all: false,
            });
            self.scroll_to = Some(id);
            return;
        }

        let range = if hit.block_ord.is_none() {
            hit.match_chars
        } else {
            None
        };
        self.focus = Focus::Title;
        self.pending = Some(PendingFocus {
            target: Focus::Title,
            range,
            select_all: false,
        });
    }

    pub fn persist_search_options(&mut self) {
        if let Some(store) = self.store.as_mut() {
            let flag = |on| if on { "1" } else { "0" };
            let _ = store.set_setting("search_regex", flag(self.search.regex));
            let _ = store.set_setting("search_match_case", flag(self.search.match_case));
            let _ = store.set_setting("search_whole_word", flag(self.search.whole_word));
        }
    }

    fn create_page(&mut self, parent: Option<PageId>) {
        self.create_page_with(parent, "", "");
    }

    fn create_folder(&mut self, parent: Option<PageId>) {
        self.create_page_with(parent, "Nova pasta", "📁");
    }

    fn create_page_with(&mut self, parent: Option<PageId>, title: &str, icon: &str) {
        self.save_now();
        let Some(store) = self.store.as_mut() else {
            return;
        };
        match store.create_page(parent, title, icon, unix_now()) {
            Ok(meta) => {
                let page = Page {
                    meta: meta.clone(),
                    blocks: vec![Block::new(self.ids.next(), BlockKind::Paragraph)],
                };
                if let Err(err) = store.save_page(&page) {
                    self.toast(format!("Erro ao criar página: {err}"));
                }
                self.reload_pages();
                self.load_page_from_db(meta.id);
                self.sidebar_scroll_to = Some(meta.id);
                if let Some(parent) = parent {
                    self.expand_page(parent);
                }
                self.pending = Some(PendingFocus {
                    target: Focus::Title,
                    range: None,
                    select_all: true,
                });
                self.focus = Focus::Title;
                self.reset_scroll = true;
            }
            Err(err) => self.toast(format!("Erro ao criar página: {err}")),
        }
    }

    fn duplicate_page(&mut self, source: PageId) {
        let Some(meta) = self.meta_of(source).cloned() else {
            return;
        };
        // A duplicata e lida do banco, entao o que esta na tela precisa estar la.
        self.save_now();
        let title = format!("{} (cópia)", meta.display_title());
        let Some(store) = self.store.as_mut() else {
            return;
        };
        let duplicated = store.duplicate_page_tree(source, unix_now(), &title);
        match duplicated {
            Ok(total) => {
                self.reload_pages();
                // `duplicate_page_tree` devolve so a contagem: a raiz nova e a
                // pagina mais recente com o pai e o titulo da copia.
                let new_root = self
                    .pages
                    .iter()
                    .filter(|page| page.parent == meta.parent && page.title == title)
                    .max_by_key(|page| page.id)
                    .map(|page| page.id);
                if let Some(new_root) = new_root {
                    self.load_page_from_db(new_root);
                }
                if total > 1 {
                    self.toast(format!("Página duplicada ({} subpáginas)", total - 1));
                } else {
                    self.toast("Página duplicada");
                }
            }
            Err(err) => self.toast(format!("Erro ao duplicar: {err}")),
        }
    }

    fn delete_page(&mut self, id: PageId) {
        let removed: HashSet<PageId> = std::iter::once(id).chain(self.descendants(id)).collect();
        let affected_current = self
            .current
            .is_some_and(|current| removed.contains(&current));
        if affected_current {
            self.save_now();
            if self.dirty || self.revision_pending {
                return;
            }
        }
        let result = self
            .store
            .as_mut()
            .map(|store| store.delete_page(id))
            .unwrap_or(Ok(()));
        if let Err(err) = result {
            self.toast(format!("Erro ao excluir: {err}"));
            return;
        }
        let move_stays_available = |entry: &PageMove| {
            !removed.contains(&entry.id)
                && !entry
                    .from
                    .parent
                    .is_some_and(|parent| removed.contains(&parent))
                && !entry
                    .to
                    .parent
                    .is_some_and(|parent| removed.contains(&parent))
        };
        self.page_moves.undo.retain(move_stays_available);
        self.page_moves.redo.retain(move_stays_available);
        self.reload_pages();
        if affected_current {
            self.current = None;
            self.dirty = false;
            self.clear_revision_pending();
            self.history.undo.clear();
            self.history.redo.clear();
            if let Some(next) = self.pages.first().map(|page| page.id) {
                self.load_page_from_db(next);
            } else {
                self.page = Page::placeholder();
                self.scroll_to = None;
                self.editor_scroll_offset = 0.0;
                self.page_scroll_restore = None;
                self.focus = Focus::None;
                self.window_title.clear();
            }
        }
        self.toast("Página movida para a lixeira");
    }

    pub fn reload_pages(&mut self) {
        if let Some(store) = self.store.as_ref() {
            self.pages = store.list_pages().unwrap_or_default();
        }
        self.prune_collapsed();
    }

    fn reload_trash(&mut self) {
        let Some(store) = self.store.as_ref() else {
            return;
        };
        match store.list_trash() {
            Ok(trash) => self.trash = trash,
            Err(err) => {
                self.trash.clear();
                self.toast(format!("Erro ao carregar a lixeira: {err}"));
            }
        }
    }

    fn restore_page(&mut self, id: PageId) {
        let Some(store) = self.store.as_mut() else {
            return;
        };
        match store.restore_page(id) {
            Ok(_) => {
                self.reload_pages();
                self.toast("Página restaurada");
                self.reload_trash();
            }
            Err(err) => self.toast(format!("Erro ao restaurar a página: {err}")),
        }
    }

    fn purge_page(&mut self, id: PageId) {
        let Some(store) = self.store.as_mut() else {
            return;
        };
        match store.purge_page(id) {
            Ok(()) => {
                self.toast("Página excluída definitivamente");
                self.reload_trash();
            }
            Err(err) => self.toast(format!("Erro ao excluir a página definitivamente: {err}")),
        }
    }

    /// Chamadas que mudam a arvore passam por aqui: ajusta `collapsed` ao
    /// banco (ids sumidos) e persiste se algo mudou.
    fn prune_collapsed(&mut self) {
        let known: HashSet<PageId> = self.pages.iter().map(|page| page.id).collect();
        let before = self.collapsed.len();
        self.collapsed.retain(|id| known.contains(id));
        if self.collapsed.len() != before {
            self.persist_collapsed();
        }
    }

    fn persist_collapsed(&mut self) {
        let value = format_collapsed_pages(&self.collapsed);
        if let Some(store) = self.store.as_mut() {
            let _ = store.set_setting("collapsed_pages", &value);
        }
    }

    fn toggle_collapsed(&mut self, id: PageId) {
        if !self.collapsed.remove(&id) {
            self.collapsed.insert(id);
        }
        self.persist_collapsed();
    }

    fn expand_page(&mut self, id: PageId) {
        if self.collapsed.remove(&id) {
            self.persist_collapsed();
        }
    }

    /// Abre os ancestrais para o item movido aparecer na arvore.
    fn reveal_page(&mut self, id: PageId) {
        let ancestors: Vec<PageId> = self
            .path_to(id)
            .into_iter()
            .filter(|ancestor| *ancestor != id)
            .collect();
        let mut changed = false;
        for ancestor in ancestors {
            changed |= self.collapsed.remove(&ancestor);
        }
        if changed {
            self.persist_collapsed();
        }
    }

    fn page_spot(&self, id: PageId) -> Option<PageSpot> {
        let meta = self.meta_of(id)?;
        let mut siblings: Vec<&PageMeta> = self
            .pages
            .iter()
            .filter(|sibling| sibling.parent == meta.parent)
            .collect();
        // Mesma ordem de `Store::sibling_ids` (sort, id); `move_page` usa ela.
        siblings.sort_by_key(|sibling| (sibling.sort, sibling.id));
        let index = siblings.iter().position(|sibling| sibling.id == id)?;
        Some(PageSpot {
            parent: meta.parent,
            sort: meta.sort.max(0) as u32,
            index,
        })
    }

    /// Indice de insercao que devolve `id` ao lugar antigo. As irmas restantes
    /// mantem a ordem relativa, entao o indice gravado antes do movimento
    /// continua valendo (com clamp para sorts burados por exclusoes).
    fn index_for_spot(&self, id: PageId, spot: PageSpot) -> usize {
        let siblings = self
            .pages
            .iter()
            .filter(|meta| meta.parent == spot.parent && meta.id != id)
            .count();
        spot.index.min(siblings)
    }

    fn record_page_move(&mut self, id: PageId, before: PageSpot) {
        let Some(after) = self.page_spot(id) else {
            return;
        };
        if before == after {
            return;
        }
        self.page_moves.undo.push(PageMove {
            id,
            from: before,
            to: after,
        });
        if self.page_moves.undo.len() > PAGE_MOVE_HISTORY_LIMIT {
            self.page_moves.undo.remove(0);
        }
        self.page_moves.redo.clear();
    }

    fn after_page_move(&mut self, id: PageId, before: Option<PageSpot>, remember: bool) {
        self.reload_pages();
        if remember && let Some(before) = before {
            self.record_page_move(id, before);
        }
        if let Some(parent) = self.meta_of(id).and_then(|meta| meta.parent) {
            self.expand_page(parent);
        }
        self.reveal_page(id);
        self.sidebar_scroll_to = Some(id);
    }

    /// Move a pagina e registra o movimento no historico da sidebar.
    pub(crate) fn apply_page_move(
        &mut self,
        id: PageId,
        parent: Option<PageId>,
        index: usize,
    ) -> bool {
        let before = self.page_spot(id);
        let Some(store) = self.store.as_mut() else {
            return false;
        };
        match store.move_page(id, parent, index) {
            Ok(()) => {
                self.after_page_move(id, before, true);
                true
            }
            Err(err) => {
                self.toast(format!("Não foi possível mover: {err}"));
                false
            }
        }
    }

    /// Executa um gesto de navegacao do `Store` (Alt+setas) com o mesmo
    /// bookkeeping de historico/expansao do arrasto.
    pub(crate) fn apply_page_gesture(
        &mut self,
        id: PageId,
        gesture: impl FnOnce(&mut Store) -> anyhow::Result<bool>,
    ) -> bool {
        let before = self.page_spot(id);
        let Some(store) = self.store.as_mut() else {
            return false;
        };
        match gesture(store) {
            Ok(true) => {
                self.after_page_move(id, before, true);
                true
            }
            Ok(false) => false,
            Err(err) => {
                self.toast(format!("Não foi possível mover: {err}"));
                false
            }
        }
    }

    /// Reposiciona sem criar entrada nova (usado por undo/redo).
    fn restore_page_spot(&mut self, id: PageId, spot: PageSpot) -> bool {
        let index = self.index_for_spot(id, spot);
        let Some(store) = self.store.as_mut() else {
            return false;
        };
        match store.move_page(id, spot.parent, index) {
            Ok(()) => {
                self.after_page_move(id, None, false);
                true
            }
            Err(err) => {
                self.toast(format!("Não foi possível mover: {err}"));
                false
            }
        }
    }

    fn undo_page_move(&mut self) {
        let Some(entry) = self.page_moves.undo.pop() else {
            return;
        };
        if !self.restore_page_spot(entry.id, entry.from) {
            return;
        }
        self.page_moves.redo.push(entry);
        if self.page_moves.redo.len() > PAGE_MOVE_HISTORY_LIMIT {
            self.page_moves.redo.remove(0);
        }
        self.toast("Movimento desfeito");
    }

    fn redo_page_move(&mut self) {
        let Some(entry) = self.page_moves.redo.pop() else {
            return;
        };
        if !self.restore_page_spot(entry.id, entry.to) {
            return;
        }
        self.page_moves.undo.push(entry);
        if self.page_moves.undo.len() > PAGE_MOVE_HISTORY_LIMIT {
            self.page_moves.undo.remove(0);
        }
        self.toast("Movimento refeito");
    }

    fn mark_revision_pending(&mut self) {
        self.revision_pending = true;
        self.revision_due_at = self.now + REVISION_DEBOUNCE_SECS;
    }

    fn clear_revision_pending(&mut self) {
        self.revision_pending = false;
        self.revision_due_at = 0.0;
    }

    /// Persiste a página atual no SQLite sem gravar revisão no histórico.
    /// Usado pelo autosave rápido; agenda a revisão automática para 60 s depois.
    pub fn save_page_without_revision(&mut self) {
        if !self.dirty {
            return;
        }
        let Some(id) = self.current else {
            return;
        };
        let Some(store) = self.store.as_mut() else {
            return;
        };
        let previous_updated_at = self.page.meta.updated_at;
        self.page.meta.updated_at = unix_now();
        match store.save_page(&self.page) {
            Ok(()) => {
                self.dirty = false;
                self.last_save = self.now;
                self.saved_flash = self.now;
                self.mark_revision_pending();
                if let Some(meta) = self.pages.iter_mut().find(|page| page.id == id) {
                    meta.title = self.page.meta.title.clone();
                    meta.icon = self.page.meta.icon.clone();
                    meta.updated_at = self.page.meta.updated_at;
                }
            }
            Err(err) => {
                self.page.meta.updated_at = previous_updated_at;
                self.toast(format!("Erro ao salvar: {err}"));
            }
        }
    }

    /// Grava revisão pendente após 60 s contínuos sem editar.
    /// Não reescreve blocos nem altera `updated_at`.
    pub fn maybe_record_idle_revision(&mut self) {
        if self.dirty {
            let due_from_edit = self.last_edit + REVISION_DEBOUNCE_SECS;
            if !self.revision_pending || due_from_edit > self.revision_due_at {
                self.revision_pending = true;
                self.revision_due_at = due_from_edit;
            }
            return;
        }
        if !self.revision_pending || self.now < self.revision_due_at {
            return;
        }
        let Some(id) = self.current else {
            self.clear_revision_pending();
            return;
        };
        let Some(store) = self.store.as_mut() else {
            return;
        };
        let revision_md = markdown::to_markdown(&self.page.blocks);
        let created_at_ms = unix_now_ms();
        match store.record_revision(id, &revision_md, created_at_ms) {
            Ok(_) => {
                self.clear_revision_pending();
                self.history_revisions_page = None;
            }
            Err(err) => {
                self.revision_due_at = self.now + REVISION_DEBOUNCE_SECS;
                self.toast(format!("Erro ao salvar histórico: {err}"));
            }
        }
    }

    pub fn save_now(&mut self) {
        if !self.dirty && !self.revision_pending {
            return;
        }
        let Some(id) = self.current else {
            self.clear_revision_pending();
            return;
        };
        let Some(store) = self.store.as_mut() else {
            return;
        };
        let revision_md = markdown::to_markdown(&self.page.blocks);
        let created_at_ms = unix_now_ms();
        if !self.dirty {
            match store.record_revision(id, &revision_md, created_at_ms) {
                Ok(_) => {
                    self.clear_revision_pending();
                    self.history_revisions_page = None;
                }
                Err(err) => {
                    self.toast(format!("Erro ao salvar: {err}"));
                }
            }
            return;
        }
        let previous_updated_at = self.page.meta.updated_at;
        self.page.meta.updated_at = unix_now();
        match store.save_page_with_revision(&self.page, Some(&revision_md), created_at_ms) {
            Ok(_) => {
                self.dirty = false;
                self.clear_revision_pending();
                self.last_save = self.now;
                self.saved_flash = self.now;
                self.history_revisions_page = None;
                if let Some(meta) = self.pages.iter_mut().find(|page| page.id == id) {
                    meta.title = self.page.meta.title.clone();
                    meta.icon = self.page.meta.icon.clone();
                    meta.updated_at = self.page.meta.updated_at;
                }
            }
            Err(err) => {
                self.page.meta.updated_at = previous_updated_at;
                self.toast(format!("Erro ao salvar: {err}"));
            }
        }
    }

    fn set_theme(&mut self, mode: Mode) {
        if self.mode == mode {
            return;
        }
        self.mode = mode;
        self.theme_applied = None;
        if let Some(store) = self.store.as_mut() {
            let _ = store.set_setting("theme", self.mode.as_str());
        }
    }

    /// Passo de 0.1 entre 0.75 e 1.6; sempre força reaplicar as fontes.
    pub(crate) fn set_zoom(&mut self, zoom: f32) {
        self.zoom = ((zoom * 100.0).round() / 100.0).clamp(0.75, 1.6);
        self.theme_applied = None;
    }

    fn open_settings(&mut self) {
        self.settings_open = true;
        self.page_menu = None;
        self.close_history();
        self.refresh_block_count();
    }

    pub(crate) fn close_history(&mut self) {
        self.history_open = false;
        self.history_selected = None;
        self.history_revisions.clear();
        self.history_revisions_page = None;
    }

    pub(crate) fn refresh_history_revisions(&mut self) {
        let Some(page_id) = self.current else {
            self.history_revisions.clear();
            self.history_revisions_page = None;
            self.history_selected = None;
            return;
        };
        let mut revisions = self
            .store
            .as_ref()
            .and_then(|store| store.revisions(page_id).ok())
            .unwrap_or_default();
        revisions.reverse();
        self.history_revisions_page = Some(page_id);
        if !self
            .history_selected
            .is_some_and(|ts| revisions.iter().any(|rev| rev.created_at == ts))
        {
            self.history_selected = revisions.first().map(|rev| rev.created_at);
        }
        self.history_revisions = revisions;
    }

    fn open_history(&mut self) {
        self.close_trash();
        self.history_open = true;
        self.history_selected = None;
        self.page_menu = None;
        self.settings_open = false;
        self.markdown_open = false;
        self.shortcuts_open = false;
        self.search.open = false;
        self.image_viewer = None;
        self.confirm_delete = None;
        self.refresh_history_revisions();
    }

    fn open_trash(&mut self) {
        self.close_history();
        self.page_menu = None;
        self.block_menu = None;
        self.code_lang_menu = None;
        self.close_emoji_picker();
        self.slash = None;
        self.settings_open = false;
        self.markdown_open = false;
        self.shortcuts_open = false;
        self.search.open = false;
        self.image_viewer = None;
        self.confirm_delete = None;
        self.confirm_purge = None;
        self.trash_open = true;
        self.reload_trash();
    }

    fn close_trash(&mut self) {
        self.confirm_purge = None;
        self.trash_open = false;
    }

    pub fn restore_revision(&mut self, created_at: i64) {
        let Some(page_id) = self.current else {
            return;
        };
        let target = {
            let Some(store) = self.store.as_ref() else {
                return;
            };
            match store.revisions(page_id) {
                Ok(revisions) => revisions
                    .into_iter()
                    .find(|rev| rev.created_at == created_at),
                Err(err) => {
                    self.toast(format!("Erro ao carregar histórico: {err}"));
                    return;
                }
            }
        };
        let Some(target) = target else {
            return;
        };

        let current_md = markdown::to_markdown(&self.page.blocks);
        if current_md != target.content {
            if self.dirty || self.revision_pending {
                self.save_now();
            } else if let Some(store) = self.store.as_mut() {
                let _ = store.record_revision(page_id, &current_md, unix_now_ms());
            }
        }

        let drafts = markdown::parse_revision_blocks(&target.content);
        let mut restored_blocks = Vec::with_capacity(drafts.len().max(1));
        let mut restored_asset_sizes: Vec<(u64, (u32, u32))> = Vec::new();
        for draft in drafts {
            if draft.kind == BlockKind::Image {
                let size = draft.text.parse::<u64>().ok().and_then(|asset_id| {
                    self.store
                        .as_ref()
                        .and_then(|store| store.asset_size(asset_id).ok().flatten())
                        .map(|size| (asset_id, size))
                });
                let Some((asset_id, size)) = size else {
                    continue;
                };
                restored_asset_sizes.push((asset_id, size));
            }
            restored_blocks.push(draft.into_block(self.ids.next()));
        }
        if restored_blocks.is_empty() {
            restored_blocks.push(Block::new(self.ids.next(), BlockKind::Paragraph));
        }

        self.begin_change();
        self.page.blocks = restored_blocks;
        for (asset_id, size) in restored_asset_sizes {
            self.asset_sizes.insert(asset_id, size);
            self.broken_assets.remove(&asset_id);
        }
        self.block_heights.clear();
        self.block_rows.clear();
        self.block_rects.clear();
        self.block_galleys.clear();
        self.cursors.clear();
        self.hover_block = None;
        self.block_selection = None;
        self.text_span = None;
        self.text_anchor = None;
        self.text_dragging = false;
        self.native_drag_origin = None;
        self.slash = None;
        let first_block_id = self.page.blocks[0].id;
        self.focus = Focus::Block(first_block_id);
        self.cursors.insert(first_block_id, (0, 0));
        self.pending = Some(PendingFocus {
            target: Focus::Block(first_block_id),
            range: Some((0, 0)),
            select_all: false,
        });
        self.scroll_to = Some(first_block_id);
        self.page_scroll_restore = None;
        self.end_change();

        self.history_revisions_page = None;
        self.toast("Versão restaurada");
    }

    fn refresh_block_count(&mut self) {
        if let Some(store) = self.store.as_ref() {
            self.settings_block_count = store.block_count().unwrap_or(0);
        }
    }

    pub fn toast(&mut self, text: impl Into<String>) {
        let text = text.into();
        self.toast = Some(Toast {
            text,
            until: self.now + 2.8,
        });
    }

    // -----------------------------------------------------------------------
    // Updates
    // -----------------------------------------------------------------------

    fn init_updater(&mut self, ctx: &Context) {
        let stored = self
            .store
            .as_ref()
            .and_then(|store| store.setting("auto_update_check").ok().flatten());
        let enabled = parse_auto_update(stored.as_deref());
        let disabled_by_env = std::env::var("SIMION_NO_UPDATE_CHECK")
            .map(|value| value == "1" || value.eq_ignore_ascii_case("true"))
            .unwrap_or(false);
        self.update.auto_enabled = enabled;
        self.update.env_disabled = disabled_by_env;
        self.update.auto = enabled && !disabled_by_env;
        self.update.last_check = self
            .store
            .as_ref()
            .and_then(|store| store.setting("last_update_check").ok().flatten())
            .and_then(|value| value.parse::<i64>().ok())
            .unwrap_or(0);
        self.restore_pending_update();

        if self.update.auto && updater::check_due(self.update.last_check, unix_now()) {
            self.start_update_check(ctx, false);
        }
    }

    /// Reoferece um download concluído numa sessão anterior, sem consultar a
    /// API nem baixar de novo. O arquivo temporário pode ter sido apagado.
    fn restore_pending_update(&mut self) {
        let Some(value) = self
            .store
            .as_ref()
            .and_then(|store| store.setting(updater::PENDING_UPDATE_KEY).ok().flatten())
        else {
            return;
        };
        let pending = updater::parse_pending_update(&value).filter(|(version, path)| {
            path.is_file() && updater::is_newer(version, env!("CARGO_PKG_VERSION"))
        });
        match pending {
            Some((version, path)) => {
                self.update.status = UpdateStatus::Ready {
                    release: updater::pending_release(&version),
                    path,
                };
            }
            None => self.clear_pending_update(),
        }
    }

    fn remember_pending_update(&mut self, release: &Release, path: &Path) {
        if let Some(store) = self.store.as_mut() {
            let value = updater::format_pending_update(&release.version, path);
            let _ = store.set_setting(updater::PENDING_UPDATE_KEY, &value);
        }
    }

    fn clear_pending_update(&mut self) {
        if let Some(store) = self.store.as_mut() {
            // O `Store` só expõe upsert; valor vazio equivale a "sem pendência"
            // para `parse_pending_update`.
            let _ = store.set_setting(updater::PENDING_UPDATE_KEY, "");
        }
    }

    fn start_update_check(&mut self, ctx: &Context, manual: bool) {
        if matches!(&self.update.status, UpdateStatus::Checking) {
            if manual {
                self.toast("Verificando atualizações…");
            }
            return;
        }
        if let UpdateStatus::Downloading { release, .. } = &self.update.status {
            if manual {
                self.toast(format!("Baixando Simion v{}…", release.version));
            }
            return;
        }
        if let UpdateStatus::Ready { release, .. } = &self.update.status {
            if manual {
                self.toast(format!(
                    "Simion v{} já está pronto para instalar",
                    release.version
                ));
            }
            return;
        }
        // Instalador aberto: uma nova checagem descartaria a faixa "Reabrir".
        if let UpdateStatus::Installing { release, .. } = &self.update.status {
            if manual {
                self.toast(format!(
                    "Conclua o instalador da v{} e clique em Reabrir Simion",
                    release.version
                ));
            }
            return;
        }

        self.update.auto = !manual;
        self.update.status = UpdateStatus::Checking;
        if manual {
            self.toast("Verificando atualizações…");
        }

        let (sender, receiver) = mpsc::channel();
        self.update_rx = Some(receiver);
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let result = updater::check_latest();
            let _ = sender.send(UpdateMsg::CheckResult(result, manual));
            ctx.request_repaint();
        });
    }

    fn start_download(&mut self, ctx: &Context, release: Release, manual: bool) {
        let asset = match updater::select_asset(&release, updater::detect_platform()) {
            Ok(asset) => asset.clone(),
            Err(err) => {
                if manual {
                    self.update.status = UpdateStatus::Error(err.clone());
                    self.toast(format!("Erro ao atualizar: {err}"));
                } else {
                    self.update.status = UpdateStatus::Idle;
                }
                return;
            }
        };

        self.update.status = UpdateStatus::Downloading {
            release: release.clone(),
            progress: 0.0,
        };
        let (sender, receiver) = mpsc::channel();
        self.update_rx = Some(receiver);
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let mut last = Instant::now();
            let result = updater::download_asset(&asset, |progress| {
                if progress >= 1.0 || last.elapsed() >= Duration::from_millis(80) {
                    last = Instant::now();
                    let _ = sender.send(UpdateMsg::DownloadProgress(release.clone(), progress));
                    ctx.request_repaint();
                }
            });
            let message = match result {
                Ok(path) => UpdateMsg::DownloadReady(release, path),
                Err(err) => UpdateMsg::DownloadError(release, err, manual),
            };
            let _ = sender.send(message);
            ctx.request_repaint();
        });
    }

    fn drain_update_messages(&mut self, ctx: &Context) {
        let mut messages = Vec::new();
        let mut disconnected = false;
        if let Some(receiver) = self.update_rx.as_ref() {
            loop {
                match receiver.try_recv() {
                    Ok(message) => messages.push(message),
                    Err(TryRecvError::Empty) => break,
                    Err(TryRecvError::Disconnected) => {
                        disconnected = true;
                        break;
                    }
                }
            }
        }
        if disconnected {
            self.update_rx = None;
        }
        for message in messages {
            self.handle_update_message(message, ctx);
        }
    }

    fn handle_update_message(&mut self, message: UpdateMsg, ctx: &Context) {
        match message {
            UpdateMsg::CheckResult(Ok(None), manual) => {
                self.update.status = UpdateStatus::UpToDate;
                self.record_update_check();
                if manual {
                    self.toast("Simion está atualizado");
                }
            }
            UpdateMsg::CheckResult(Ok(Some(release)), manual) => {
                self.record_update_check();
                self.update.dismissed = None;
                self.update.status = UpdateStatus::Available(release.clone());
                // A atualização automática baixa sem esperar o usuário.
                self.start_download(ctx, release, manual);
            }
            UpdateMsg::CheckResult(Err(err), manual) => {
                if manual {
                    self.update.status = UpdateStatus::Error(err.clone());
                    self.toast(format!("Erro ao verificar atualizações: {err}"));
                } else {
                    // Uma checagem automática que falha não deve incomodar.
                    self.update.status = UpdateStatus::Idle;
                }
            }
            UpdateMsg::DownloadProgress(release, progress) => {
                if matches!(&self.update.status, UpdateStatus::Downloading { .. }) {
                    self.update.status = UpdateStatus::Downloading { release, progress };
                }
            }
            UpdateMsg::DownloadReady(release, path) => {
                self.remember_pending_update(&release, &path);
                self.update.status = UpdateStatus::Ready { release, path };
                self.toast("Atualização baixada — pronta para instalar");
            }
            UpdateMsg::DownloadError(release, err, manual) => {
                if manual {
                    self.update.status = UpdateStatus::Error(err.clone());
                    self.toast(format!("Erro ao baixar Simion v{}: {err}", release.version));
                } else {
                    self.update.status = UpdateStatus::Idle;
                }
            }
        }
    }

    fn record_update_check(&mut self) {
        let now = unix_now();
        self.update.last_check = now;
        if let Some(store) = self.store.as_mut() {
            let _ = store.set_setting("last_update_check", &now.to_string());
        }
    }

    fn apply_update_now(&mut self) {
        let UpdateStatus::Ready { release, path } = self.update.status.clone() else {
            return;
        };
        // A página precisa estar no SQLite antes de o processo ser reiniciado.
        self.save_now();
        // Portátil: o processo sai dentro de `apply_update`; limpa a pendência
        // antes, mas restaura se a substituição/respawn falhar e o app seguir
        // vivo. Instalador de pacote: mantém a chave para reoferecer ao abrir.
        let portable = updater::replaces_running_app(&path);
        if portable {
            self.clear_pending_update();
        }
        match updater::apply_update(&path) {
            Ok(ApplyOutcome::InstallerOpened) => {
                // Mantém release/caminho para a faixa oferecer "Reabrir Simion".
                self.update.status = UpdateStatus::Installing { release, path };
                self.update.dismissed = None;
                self.toast("Instalador aberto — conclua a instalação");
            }
            Ok(ApplyOutcome::Restarted) => self.clear_pending_update(),
            Err(err) => {
                // Mantém o estado Ready: o download continua disponível.
                if portable {
                    self.remember_pending_update(&release, &path);
                }
                self.toast(format!(
                    "Não foi possível atualizar para v{}: {err}",
                    release.version
                ));
            }
        }
    }

    /// Reabre o Simion depois de o usuário concluir o instalador do sistema.
    /// Só sai se o novo processo foi iniciado; senão segue aberto com o erro.
    fn relaunch_now(&mut self) {
        self.save_now();
        match updater::relaunch_current() {
            Ok(()) => std::process::exit(0),
            Err(err) => self.toast(format!("Não foi possível reabrir o Simion: {err}")),
        }
    }

    fn dismiss_update(&mut self) {
        if let Some(version) = self
            .update
            .status
            .release()
            .map(|release| release.version.clone())
        {
            self.update.dismissed = Some(version);
        } else {
            self.update.status = UpdateStatus::Idle;
        }
    }

    // -----------------------------------------------------------------------
    // History
    // -----------------------------------------------------------------------

    pub fn begin_change(&mut self) {
        self.flush_history(true);
        self.history.typing = None;
        self.history.last = self.editor_snapshot();
    }

    pub fn end_change(&mut self) {
        self.dirty = true;
        self.last_edit = self.now;
        self.mark_revision_pending();
        self.flush_history(true);
    }

    pub fn editor_snapshot(&self) -> Snapshot {
        let mut snapshot = snapshot_of(&self.page);
        snapshot.focus = self.focus;
        snapshot.cursors = self.cursors.clone();
        snapshot.title_cursor = self.title_cursor;
        if let Some(pending) = &self.pending {
            snapshot.focus = pending.target;
            if let Some((a, b)) = pending.range {
                match pending.target {
                    Focus::Block(id) => {
                        snapshot.cursors.insert(id, (b, a));
                    }
                    Focus::Title => snapshot.title_cursor = Some((b, a)),
                    Focus::None => {}
                }
            }
        }
        snapshot
    }

    pub fn record_text_change(&mut self, before: Snapshot, typing: bool) {
        let continuation = typing
            && self.history.typing == Some(before.focus)
            && before.cursors == self.history.last.cursors
            && self.now - self.history.pushed_at <= 0.9;
        if !continuation {
            self.history.undo.push(before);
            if self.history.undo.len() > EDIT_HISTORY_LIMIT {
                self.history.undo.remove(0);
            }
        }
        self.history.redo.clear();
        self.history.typing = typing.then_some(self.focus);
        self.history.last = self.editor_snapshot();
        self.history.hash = hash_page(&self.page);
        self.history.pushed_at = self.now;
        self.mark_revision_pending();
    }

    pub fn flush_history(&mut self, force: bool) {
        let hash = hash_page(&self.page);
        if hash != self.history.hash {
            self.history.undo.push(self.history.last.clone());
            if self.history.undo.len() > EDIT_HISTORY_LIMIT {
                self.history.undo.remove(0);
            }
            self.history.redo.clear();
            self.history.last = self.editor_snapshot();
            self.history.hash = hash;
            self.history.pushed_at = self.now;
            self.history.typing = None;
        } else if force {
            self.history.last = self.editor_snapshot();
        }
    }

    fn apply_snapshot(&mut self, snapshot: Snapshot) {
        // A stale widget id may refer to a block removed by a structural edit.
        // Preserve its document position before replacing the block list.
        let fallback_index = match snapshot.focus {
            Focus::Block(id) => self.index_of(id),
            _ => None,
        }
        .or_else(|| match self.focus {
            Focus::Block(id) => self.index_of(id),
            _ => None,
        })
        .unwrap_or(0);
        let fallback_cursor = match snapshot.focus {
            Focus::Block(id) => snapshot.cursors.get(&id).copied(),
            _ => None,
        };
        self.text_span = None;
        self.text_anchor = None;
        self.text_dragging = false;
        self.native_drag_origin = None;
        self.page.meta.title = snapshot.title;
        self.page.meta.icon = snapshot.icon;
        self.page.blocks = snapshot.blocks;
        for block in &mut self.page.blocks {
            self.ids.observe(block.id);
        }
        if self.page.blocks.is_empty() {
            self.page
                .blocks
                .push(Block::new(self.ids.next(), BlockKind::Paragraph));
        }
        self.block_heights.clear();
        self.block_rows.clear();
        self.block_rects.clear();
        self.block_galleys.clear();
        self.cursors = snapshot.cursors;
        self.title_cursor = snapshot.title_cursor;
        self.focus = snapshot.focus;
        if self.focus == Focus::None
            || matches!(self.focus, Focus::Block(id) if self.index_of(id).is_none())
        {
            let block = &self.page.blocks[fallback_index.min(self.page.blocks.len() - 1)];
            self.focus = Focus::Block(block.id);
            self.cursors
                .entry(block.id)
                .or_insert(fallback_cursor.unwrap_or((0, 0)));
        }
        if let Focus::Block(id) = self.focus {
            let chars = self.page.blocks[self.index_of(id).unwrap()]
                .text
                .chars()
                .count();
            let cursor = self.cursors.entry(id).or_insert((0, 0));
            cursor.0 = cursor.0.min(chars);
            cursor.1 = cursor.1.min(chars);
        }
        self.block_selection = None;
        self.slash = None;
        self.close_history();
        self.history.typing = None;
        let range = match self.focus {
            Focus::Block(id) => self.cursors.get(&id).map(|&(a, b)| (b, a)),
            Focus::Title => self.title_cursor.map(|(a, b)| (b, a)),
            Focus::None => None,
        };
        self.pending = Some(PendingFocus {
            target: self.focus,
            range,
            select_all: false,
        });
        self.scroll_to = match self.focus {
            Focus::Block(id) => Some(id),
            _ => None,
        };
        self.page_scroll_restore = None;
    }

    pub fn undo(&mut self) {
        self.flush_history(true);
        let Some(previous) = self.history.undo.pop() else {
            return;
        };
        self.history.redo.push(self.editor_snapshot());
        self.apply_snapshot(previous);
        self.history.last = self.editor_snapshot();
        self.history.hash = hash_page(&self.page);
        self.history.pushed_at = self.now;
        self.dirty = true;
        self.last_edit = self.now;
        self.mark_revision_pending();
    }

    pub fn redo(&mut self) {
        self.flush_history(true);
        let Some(next) = self.history.redo.pop() else {
            return;
        };
        self.history.undo.push(self.editor_snapshot());
        self.apply_snapshot(next);
        self.history.last = self.editor_snapshot();
        self.history.hash = hash_page(&self.page);
        self.history.pushed_at = self.now;
        self.dirty = true;
        self.last_edit = self.now;
        self.mark_revision_pending();
    }

    // -----------------------------------------------------------------------
    // Page-level helpers
    // -----------------------------------------------------------------------

    pub fn export_markdown(&mut self, page_id: PageId) {
        self.save_now();
        let (title, markdown_text) = if self.current == Some(page_id) {
            (
                self.title(),
                markdown::page_markdown(&self.title(), &self.page.blocks),
            )
        } else {
            let Some(store) = self.store.as_ref() else {
                return;
            };
            let Some(meta) = store.page_meta(page_id).ok().flatten() else {
                return;
            };
            let blocks = store.load_blocks(page_id).unwrap_or_default();
            let title = meta.display_title().to_owned();
            (title.clone(), markdown::page_markdown(&title, &blocks))
        };
        let dir = export_dir();
        if let Err(err) = std::fs::create_dir_all(&dir) {
            self.toast(format!("Erro ao criar pasta: {err}"));
            return;
        }
        let path = dir.join(format!("{}.md", slugify(&title)));
        match std::fs::write(&path, markdown_text) {
            Ok(()) => self.toast(format!("Exportado para {}", path.display())),
            Err(err) => self.toast(format!("Erro ao exportar: {err}")),
        }
    }

    fn copy_markdown(&mut self, ctx: &Context, page_id: PageId) {
        let markdown_text = if self.current == Some(page_id) {
            markdown::page_markdown(&self.title(), &self.page.blocks)
        } else {
            self.store
                .as_ref()
                .and_then(|store| {
                    let meta = store.page_meta(page_id).ok().flatten()?;
                    let blocks = store.load_blocks(page_id).ok()?;
                    Some(markdown::page_markdown(meta.display_title(), &blocks))
                })
                .unwrap_or_default()
        };
        if markdown_text.trim().is_empty() {
            self.toast("Esta página está vazia");
            return;
        }
        self.copy_rich_text(ctx, &markdown_text);
        self.toast("Markdown copiado");
    }

    pub(crate) fn copy_rich_text(&mut self, ctx: &Context, markdown: &str) {
        copy_rich_text_with(ctx, markdown, |html, plain| {
            // Avoid mutating the host OS clipboard during `cargo test`, keeping
            // harness tests deterministic on both headless and desktop machines.
            if cfg!(test) {
                let _ = (html, plain);
                return false;
            }
            if self.clipboard.is_none() {
                let Ok(clipboard) = arboard::Clipboard::new() else {
                    return false;
                };
                self.clipboard = Some(clipboard);
            }
            let result = self
                .clipboard
                .as_mut()
                .expect("clipboard initialized")
                .set_html(html, Some(plain));
            if result.is_err() {
                self.clipboard = None;
                return false;
            }
            true
        });
    }

    fn import_markdown(&mut self, path: PathBuf) {
        let bytes = match std::fs::read(&path) {
            Ok(bytes) => bytes,
            Err(err) => {
                self.toast(format!("Não foi possível ler o arquivo: {err}"));
                return;
            }
        };
        let text = String::from_utf8_lossy(&bytes).to_string();
        let title = path
            .file_stem()
            .map(|stem| stem.to_string_lossy().to_string())
            .unwrap_or_else(|| "Página importada".to_owned());
        self.save_now();
        let created = {
            let Some(store) = self.store.as_mut() else {
                return;
            };
            match store.create_page(None, &title, "", unix_now()) {
                Ok(meta) => {
                    let mut blocks: Vec<Block> = markdown::parse_blocks(&text, true)
                        .into_iter()
                        .map(|draft| draft.into_block(self.ids.next()))
                        .collect();
                    if blocks.is_empty() {
                        blocks.push(Block::new(self.ids.next(), BlockKind::Paragraph));
                    }
                    let page = Page {
                        meta: meta.clone(),
                        blocks,
                    };
                    if let Err(err) = store.save_page(&page) {
                        self.toast(format!("Erro ao importar: {err}"));
                    }
                    Some(meta)
                }
                Err(err) => {
                    self.toast(format!("Erro ao importar: {err}"));
                    None
                }
            }
        };
        if let Some(meta) = created {
            self.reload_pages();
            self.load_page_from_db(meta.id);
            self.toast(format!("“{title}” importada"));
        }
    }

    // -----------------------------------------------------------------------
    // Actions
    // -----------------------------------------------------------------------

    fn apply_actions(&mut self, actions: Vec<Action>, ctx: &Context) {
        for action in actions {
            self.apply_action(action, ctx);
        }
    }

    fn apply_action(&mut self, action: Action, ctx: &Context) {
        match action {
            Action::BlockContext(action) => self.apply_block_context(action, ctx),
            Action::SelectPage(id) => self.open_page(id),
            Action::OpenSearchHit(hit) => {
                self.open_search_hit(hit);
                ctx.request_repaint();
            }
            Action::NewPage { parent } => self.create_page(parent),
            Action::NewFolder { parent } => self.create_folder(parent),
            Action::MovePage { id, parent, index } => {
                if self.apply_page_move(id, parent, index) {
                    self.toast("Página movida");
                }
            }
            Action::AskDelete(id) => {
                self.confirm_delete = Some(id);
                self.page_menu = None;
            }
            Action::DeletePage(id) => {
                self.confirm_delete = None;
                self.delete_page(id);
            }
            Action::OpenTrash => self.open_trash(),
            Action::CloseTrash => self.close_trash(),
            Action::RestorePage(id) => self.restore_page(id),
            Action::AskPurge(id) => self.confirm_purge = Some(id),
            Action::PurgePage(id) => {
                self.confirm_purge = None;
                self.purge_page(id);
            }
            Action::DuplicatePage(id) => {
                self.page_menu = None;
                self.duplicate_page(id);
            }
            Action::FocusTitle => {
                self.pending = Some(PendingFocus {
                    target: Focus::Title,
                    range: None,
                    select_all: true,
                });
                self.focus = Focus::Title;
                self.page_menu = None;
            }
            Action::ToggleFavorite(id) => {
                let favorite = self.meta_of(id).map(|meta| meta.favorite).unwrap_or(false);
                if let Some(store) = self.store.as_mut() {
                    let _ = store.set_favorite(id, !favorite);
                }
                if let Some(meta) = self.pages.iter_mut().find(|page| page.id == id) {
                    meta.favorite = !favorite;
                }
                if self.current == Some(id) {
                    self.page.meta.favorite = !favorite;
                }
                self.page_menu = None;
            }
            Action::ToggleCollapsed(id) => self.toggle_collapsed(id),
            Action::ToggleSidebar => self.sidebar_visible = !self.sidebar_visible,
            Action::ToggleSidebarOrder => {
                self.sidebar_recent = !self.sidebar_recent;
                self.drag_page = None;
                if let Some(store) = self.store.as_mut() {
                    let value = if self.sidebar_recent {
                        "recent"
                    } else {
                        "manual"
                    };
                    let _ = store.set_setting("sidebar_order", value);
                }
                ctx.request_repaint();
            }
            Action::ToggleFormatBar => {
                self.format_bar_visible = !self.format_bar_visible;
                if let Some(store) = self.store.as_mut() {
                    let _ = store.set_setting(
                        "format_bar",
                        if self.format_bar_visible { "1" } else { "0" },
                    );
                }
            }
            Action::ToggleTheme => self.set_theme(self.mode.toggled()),
            Action::SetTheme(mode) => self.set_theme(mode),
            Action::SetZoom(zoom) => self.set_zoom(zoom),
            Action::SetAutoUpdate(on) => {
                if let Some(store) = self.store.as_mut() {
                    let _ = store.set_setting("auto_update_check", auto_update_value(on));
                }
                self.update.auto_enabled = on;
                self.update.auto = on && !self.update.env_disabled;
            }
            Action::SetSpellEnabled(on) => {
                self.spell.set_enabled(on);
                if !on && let Some(menu) = self.spell_menu.take() {
                    egui::Popup::close_id(ctx, menu.popup_id);
                }
                if let Some(store) = self.store.as_mut() {
                    let _ = store.set_setting("spell_enabled", if on { "1" } else { "0" });
                }
                ctx.request_repaint();
            }
            Action::AddSpellWord(word) => {
                self.spell.add_user_word(&word);
                if let Some(store) = self.store.as_mut() {
                    let _ = store.set_setting("spell_user_words", &self.spell.user_words_setting());
                }
                ctx.request_repaint();
            }
            Action::OpenSettings => self.open_settings(),
            Action::CloseSettings => self.settings_open = false,
            Action::SaveNow => {
                self.save_now();
                self.toast("Salvo");
                self.refresh_block_count();
            }
            Action::CopyText(text) => {
                ctx.copy_text(text);
                self.toast("Copiado");
            }
            Action::OpenExternal(target) => open_external(&target),
            Action::OpenSearch => {
                self.open_search();
            }
            Action::OpenShortcuts => {
                self.shortcuts_open = true;
                self.close_history();
                self.page_menu = None;
            }
            Action::OpenMarkdown => {
                self.markdown_open = true;
                self.settings_open = false;
                self.close_history();
                self.page_menu = None;
            }
            Action::OpenHistory => self.open_history(),
            Action::CloseHistory => self.close_history(),
            Action::RestoreRevision(created_at) => {
                self.close_history();
                self.restore_revision(created_at);
            }
            Action::CheckUpdates => self.start_update_check(ctx, true),
            Action::StartDownload => {
                if let UpdateStatus::Available(release) = self.update.status.clone() {
                    let manual = !self.update.auto;
                    self.start_download(ctx, release, manual);
                }
            }
            Action::ApplyUpdate => self.apply_update_now(),
            Action::Relaunch => self.relaunch_now(),
            Action::DismissUpdate => self.dismiss_update(),
            Action::ExportMarkdown(id) => {
                self.page_menu = None;
                self.export_markdown(id);
            }
            Action::CopyMarkdown(id) => {
                self.page_menu = None;
                self.copy_markdown(ctx, id);
            }
            Action::OpenPageMenu(id, pos) => {
                self.page_menu = Some((id, pos));
                self.block_menu = None;
                self.close_emoji_picker();
                self.popup_guard = self.now + 0.2;
            }
            Action::OpenEmojiPicker(pos) => {
                self.open_emoji_picker(pos);
            }
            Action::SetPageIcon(icon) => {
                let normalized =
                    crate::emoji_data::normalize_custom_emoji(&icon).unwrap_or_default();
                self.begin_change();
                self.page.meta.icon = normalized.clone();
                self.end_change();
                self.save_now();
                if let Some(id) = self.current
                    && let Some(meta) = self.pages.iter_mut().find(|page| page.id == id)
                {
                    meta.icon = self.page.meta.icon.clone();
                }
                if !normalized.is_empty() {
                    self.record_recent_emoji(&normalized);
                }
                self.close_emoji_picker();
            }
            Action::ToggleTodo(id) => {
                if let Some(index) = self.index_of(id) {
                    self.begin_change();
                    self.page.blocks[index].checked = !self.page.blocks[index].checked;
                    self.end_change();
                }
            }
            Action::InsertBelow(id) => {
                if let Some(index) = self.index_of(id) {
                    self.begin_change();
                    let new_id = self.ids.next();
                    let mut block = Block::new(new_id, BlockKind::Paragraph);
                    if self.page.blocks[index].kind.is_list() {
                        block.indent = self.page.blocks[index].indent;
                    }
                    self.page.blocks.insert(index + 1, block);
                    self.end_change();
                    self.pending = Some(PendingFocus {
                        target: Focus::Block(new_id),
                        range: Some((0, 0)),
                        select_all: false,
                    });
                    self.scroll_to = Some(new_id);
                }
            }
            Action::OpenBlockMenu(id, pos) => {
                self.block_menu = Some((id, pos));
                self.block_menu_transform = false;
                self.page_menu = None;
                self.close_emoji_picker();
                self.popup_guard = self.now + 0.2;
            }
            Action::Transform(id, kind) => {
                // An image block keeps its asset id in `text`; transforming it
                // would leave that id as visible text.
                if let Some(index) = self
                    .index_of(id)
                    .filter(|&index| self.page.blocks[index].kind != BlockKind::Image)
                {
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
                    let caret = block.text.chars().count();
                    self.end_change();
                    self.block_menu = None;
                    self.pending = Some(PendingFocus {
                        target: Focus::Block(id),
                        range: Some((caret, caret)),
                        select_all: false,
                    });
                }
            }
            Action::OpenCodeLangMenu(id, pos) => {
                self.open_code_lang_menu(id, pos);
                self.block_menu = None;
                self.page_menu = None;
                self.close_emoji_picker();
                self.popup_guard = self.now + 0.2;
            }
            Action::SetBlockLang(id, lang) => self.apply_code_lang(id, &lang),
            Action::DuplicateBlock(id) => {
                self.duplicate_block(id);
                self.block_menu = None;
            }
            Action::DeleteBlock(id) => {
                if let Some(index) = self.index_of(id) {
                    self.begin_change();
                    self.page.blocks.remove(index);
                    if self.page.blocks.is_empty() {
                        self.page
                            .blocks
                            .push(Block::new(self.ids.next(), BlockKind::Paragraph));
                    }
                    let next = self.page.blocks.get(index.min(self.page.blocks.len() - 1));
                    let next_id = next.map(|block| block.id);
                    self.end_change();
                    self.block_menu = None;
                    if let Some(next_id) = next_id {
                        let caret = self
                            .page
                            .blocks
                            .iter()
                            .find(|block| block.id == next_id)
                            .map(|block| block.text.chars().count())
                            .unwrap_or(0);
                        self.pending = Some(PendingFocus {
                            target: Focus::Block(next_id),
                            range: Some((caret, caret)),
                            select_all: false,
                        });
                    }
                }
            }
            Action::MoveBlock(id, delta) => {
                if let Some(index) = self.index_of(id) {
                    let target = index as i64 + delta as i64;
                    if target >= 0 && (target as usize) < self.page.blocks.len() {
                        self.begin_change();
                        let block = self.page.blocks.remove(index);
                        self.page.blocks.insert(target as usize, block);
                        self.end_change();
                        self.block_menu = None;
                        let caret = self.page.blocks[target as usize].text.chars().count();
                        self.pending = Some(PendingFocus {
                            target: Focus::Block(id),
                            range: Some((caret, caret)),
                            select_all: false,
                        });
                    }
                }
            }
            Action::CopyBlock(id) => {
                if let Some(index) = self.index_of(id) {
                    ctx.copy_text(self.page.blocks[index].text.clone());
                    self.toast("Bloco copiado");
                    self.block_menu = None;
                }
            }
            Action::CopyImage(id) => {
                self.block_menu = None;
                self.copy_image(id);
            }
            Action::OpenImageViewer(id) => {
                self.block_menu = None;
                if let Some(asset_id) = self.image_asset_id(id) {
                    self.image_viewer = Some(asset_id);
                    ctx.memory_mut(|memory| {
                        if let Some(focused) = memory.focused() {
                            memory.surrender_focus(focused);
                        }
                    });
                } else {
                    self.toast("Imagem indisponível");
                }
            }
            Action::StartReplaceImage(id) => {
                self.block_menu = None;
                if self
                    .index_of(id)
                    .is_some_and(|index| self.page.blocks[index].kind == BlockKind::Image)
                {
                    self.pending_image_replace = Some(id);
                    self.pending_image_replace_until = self.now + IMAGE_REPLACE_TIMEOUT_SECS;
                    self.block_selection = None;
                    self.text_span = None;
                    self.pending = None;
                    self.focus = Focus::Block(id);
                    ctx.memory_mut(|memory| {
                        if let Some(focused) = memory.focused() {
                            memory.surrender_focus(focused);
                        }
                    });
                    self.toast("Cole a nova imagem (Ctrl+V)");
                }
            }
            Action::FocusBlock { id, range } => {
                self.pending = Some(PendingFocus {
                    target: Focus::Block(id),
                    range: Some(range),
                    select_all: false,
                });
                self.scroll_to = Some(id);
            }
        }
    }

    pub fn open_search(&mut self) {
        self.save_page_without_revision();
        self.search.open = true;
        self.search.focus_pending = true;
        self.search.selected = 0;
        self.search.query.clear();
        self.search.results.clear();
        self.search.pending_open = None;
        self.search_recent();
        self.page_menu = None;
        self.block_menu = None;
        self.code_lang_menu = None;
        self.close_history();
        self.close_emoji_picker();
    }

    pub(crate) fn open_emoji_picker(&mut self, pos: Pos2) {
        self.emoji_picker = Some(pos);
        self.emoji_query.clear();
        self.emoji_custom.clear();
        self.emoji_category = crate::emoji_data::EmojiCategory::All;
        self.emoji_focus = true;
        self.page_menu = None;
        self.block_menu = None;
        self.code_lang_menu = None;
        self.popup_guard = self.now + 0.2;
    }

    pub(crate) fn close_emoji_picker(&mut self) {
        self.emoji_picker = None;
        self.emoji_query.clear();
        self.emoji_custom.clear();
        self.emoji_category = crate::emoji_data::EmojiCategory::All;
        self.emoji_focus = false;
    }

    fn record_recent_emoji(&mut self, icon: &str) {
        if crate::emoji_data::record_recent_emoji(&mut self.recent_emojis, icon)
            && let Some(store) = self.store.as_mut()
        {
            let value = crate::emoji_data::format_recent_emojis(&self.recent_emojis);
            let _ = store.set_setting(crate::emoji_data::RECENT_EMOJIS_KEY, &value);
        }
    }

    // -----------------------------------------------------------------------
    // Keyboard
    // -----------------------------------------------------------------------

    fn consume(&self, ctx: &Context, key: Key, modifiers: Modifiers) -> bool {
        self.consume_key(ctx, key, modifiers)
    }

    /// Consumes one press of `key` made with exactly `modifiers`.
    ///
    /// Matches the modifiers carried by the key event itself, not the
    /// modifier state at the end of the frame: when a whole chord (Shift down,
    /// Tab, Shift up) lands in one frame, the frame state is already "no
    /// modifiers" and Shift+Tab would be taken for Tab.
    pub fn consume_key(&self, ctx: &Context, key: Key, modifiers: Modifiers) -> bool {
        ctx.input_mut(|input| {
            let position = input.events.iter().position(|event| {
                matches!(
                    event,
                    egui::Event::Key { key: k, pressed: true, modifiers: m, .. }
                        if *k == key && m.matches_exact(modifiers)
                )
            });
            position.is_some_and(|position| {
                input.events.remove(position);
                true
            })
        })
    }

    /// Gestos da arvore (Alt+setas, Ctrl+Z/Ctrl+Shift+Z de movimento) vivem
    /// na barra lateral. O criterio antigo (`self.focus == Focus::None`) nunca
    /// valia no uso real: abrir uma pagina foca o titulo ou o bloco. Agora o
    /// ponteiro sobre a sidebar basta; fora dela, so quando nenhum campo de
    /// texto tem o teclado, para Alt+setas continuar sendo do editor.
    pub(crate) fn sidebar_hotkeys_allowed(&self, ctx: &Context) -> bool {
        if !self.sidebar_visible {
            return false;
        }
        // O ponteiro manda: com ele sobre a arvore o usuario esta trabalhando
        // na pagina, inclusive logo depois de clicar numa linha (o foco cai
        // no titulo ou no primeiro bloco). Fora dela, so sem foco de texto.
        let pointer_on_sidebar = self.sidebar_rect.is_some_and(|rect| {
            ctx.pointer_hover_pos()
                .is_some_and(|position| rect.contains(position))
        });
        if pointer_on_sidebar {
            return true;
        }
        let text_focused = ctx.memory(|memory| memory.focused()).is_some();
        !text_focused
    }

    pub(crate) fn handle_keys(&mut self, ctx: &Context) {
        self.sync_editor_cursor(ctx);
        if self.trash_open || self.confirm_purge.is_some() {
            if self.consume(ctx, Key::Escape, Modifiers::NONE)
                && self.confirm_purge.take().is_none()
            {
                self.close_trash();
            }
            return;
        }
        // Ctrl+Shift+V: pede o clipboard ao eframe e marca o proximo
        // `Event::Paste` para passar direto ao `TextEdit` focado, sem o
        // parser de Markdown.
        if self.consume(ctx, Key::V, Modifiers::COMMAND | Modifiers::SHIFT) {
            self.plain_paste_pending = true;
            self.plain_paste_until = self.now + 1.0;
            ctx.send_viewport_cmd(ViewportCommand::RequestPaste);
            return;
        }
        if self.confirm_delete.is_some() {
            if self.consume(ctx, Key::Escape, Modifiers::NONE) {
                self.confirm_delete = None;
            }
            return;
        }
        if self.shortcuts_open {
            if self.consume(ctx, Key::Escape, Modifiers::NONE)
                || self.consume(ctx, Key::Slash, Modifiers::COMMAND)
            {
                self.shortcuts_open = false;
            }
            return;
        }
        if self.markdown_open {
            if self.consume(ctx, Key::Escape, Modifiers::NONE) {
                self.markdown_open = false;
            }
            return;
        }
        if self.history_open {
            if self.consume(ctx, Key::Escape, Modifiers::NONE) {
                self.close_history();
            }
            return;
        }
        if self.image_viewer.is_some() {
            if self.consume(ctx, Key::Escape, Modifiers::NONE) {
                self.image_viewer = None;
            }
            return;
        }
        if self.settings_open {
            if self.consume(ctx, Key::Escape, Modifiers::NONE)
                || self.consume(ctx, Key::Comma, Modifiers::COMMAND)
            {
                self.settings_open = false;
            }
            return;
        }
        if self.search.open {
            self.search_keys(ctx);
            return;
        }
        if self.slash.is_some() {
            self.slash_keys(ctx);
            return;
        }
        if self.code_lang_menu.is_some() {
            self.code_lang_keys(ctx);
            return;
        }
        if self.emoji_picker.is_some() {
            if self.consume(ctx, Key::Escape, Modifiers::NONE) {
                self.close_emoji_picker();
            }
            return;
        }
        if self.block_menu.is_some() || self.page_menu.is_some() {
            if self.consume(ctx, Key::Escape, Modifiers::NONE) {
                self.block_menu = None;
                self.page_menu = None;
                return;
            }
            let key_pressed = ctx.input(|input| {
                input.events.iter().any(|event| {
                    matches!(
                        event,
                        egui::Event::Key { pressed: true, .. } | egui::Event::Text(_)
                    )
                })
            });
            if key_pressed {
                self.block_menu = None;
                self.page_menu = None;
            }
            return;
        }
        if self.pending_image_replace.is_some() {
            if self.now > self.pending_image_replace_until {
                self.pending_image_replace = None;
            } else if self.consume(ctx, Key::Escape, Modifiers::NONE) {
                self.pending_image_replace = None;
                return;
            }
        }

        if self.consume(ctx, Key::K, Modifiers::COMMAND) {
            self.open_search();
            return;
        }
        if self.consume(ctx, Key::N, Modifiers::COMMAND) {
            let parent = self.current;
            self.create_page(parent);
            return;
        }
        if self.consume(ctx, Key::Backslash, Modifiers::COMMAND) {
            self.sidebar_visible = !self.sidebar_visible;
            return;
        }
        if self.consume(ctx, Key::Slash, Modifiers::COMMAND) {
            self.shortcuts_open = true;
            return;
        }
        if self.consume(ctx, Key::Comma, Modifiers::COMMAND) {
            self.open_settings();
            return;
        }
        if self.sidebar_hotkeys_allowed(ctx)
            && !self.page_moves.redo.is_empty()
            && self.consume(ctx, Key::Z, Modifiers::COMMAND | Modifiers::SHIFT)
        {
            self.redo_page_move();
            return;
        }
        if self.sidebar_hotkeys_allowed(ctx)
            && !self.page_moves.undo.is_empty()
            && self.consume(ctx, Key::Z, Modifiers::COMMAND)
        {
            self.undo_page_move();
            return;
        }
        if self.consume(ctx, Key::Z, Modifiers::COMMAND | Modifiers::SHIFT) {
            self.redo();
            return;
        }
        if self.consume(ctx, Key::Y, Modifiers::COMMAND) {
            self.redo();
            return;
        }
        if self.consume(ctx, Key::Z, Modifiers::COMMAND) {
            self.undo();
            return;
        }
        if self.consume(ctx, Key::M, Modifiers::COMMAND | Modifiers::SHIFT) {
            self.markdown_open = true;
            return;
        }
        if self.consume(ctx, Key::Equals, Modifiers::COMMAND) {
            self.set_zoom(self.zoom + 0.1);
            return;
        }
        if self.consume(ctx, Key::Minus, Modifiers::COMMAND) {
            self.set_zoom(self.zoom - 0.1);
            return;
        }
        if self.consume(ctx, Key::Num0, Modifiers::COMMAND) {
            self.set_zoom(1.0);
            return;
        }
        if self.consume(ctx, Key::S, Modifiers::COMMAND) {
            self.apply_action(Action::SaveNow, ctx);
            return;
        }

        if self.sidebar_hotkeys_allowed(ctx) && self.sidebar_keys(ctx) {
            return;
        }
        self.editor_keys(ctx);
    }
}

pub(crate) fn parse_collapsed_pages(value: Option<&str>) -> HashSet<PageId> {
    value
        .unwrap_or_default()
        .split(',')
        .filter_map(|part| part.trim().parse::<PageId>().ok())
        .collect()
}

pub(crate) fn format_collapsed_pages(ids: &HashSet<PageId>) -> String {
    let mut sorted: Vec<PageId> = ids.iter().copied().collect();
    sorted.sort_unstable();
    let parts: Vec<String> = sorted.iter().map(PageId::to_string).collect();
    parts.join(",")
}

/// `settings.auto_update_check`: ausente liga; "0"/"false" desliga.
pub(crate) fn parse_auto_update(value: Option<&str>) -> bool {
    value
        .map(|value| {
            let value = value.trim();
            value != "0" && !value.eq_ignore_ascii_case("false")
        })
        .unwrap_or(true)
}

pub(crate) fn auto_update_value(on: bool) -> &'static str {
    if on { "1" } else { "0" }
}

/// "dd/mm/aaaa hh:mm UTC". Sem dependência de fuso: descobrir o offset local
/// exigiria libc/chrono, então a data fica em UTC e diz isso.
pub(crate) fn format_check_time(ts: i64) -> String {
    if ts <= 0 {
        return "nunca".to_owned();
    }
    format!("{} UTC", crate::text::format_timestamp(ts, 0))
}

/// Encurta no meio, preservando o começo e o nome do arquivo.
pub(crate) fn truncate_middle(text: &str, max_chars: usize) -> String {
    let chars: Vec<char> = text.chars().collect();
    if chars.len() <= max_chars || max_chars < 3 {
        return text.to_owned();
    }
    let keep = max_chars - 1;
    let head = keep / 2;
    let tail = keep - head;
    let mut out: String = chars[..head].iter().collect();
    out.push('…');
    out.extend(&chars[chars.len() - tail..]);
    out
}

/// Abre caminho ou URL no programa padrão; falhas são ignoradas.
fn open_external(target: &str) {
    let program = if cfg!(target_os = "windows") {
        "explorer"
    } else if cfg!(target_os = "macos") {
        "open"
    } else {
        "xdg-open"
    };
    let _ = std::process::Command::new(program).arg(target).spawn();
}

/// O clipboard do Windows 11 (Edge/Word/Notepad) entrega `CF_HTML` *e* texto
/// simples; o egui só lê o texto simples. Então decidimos aqui: texto vindo com
/// quebras de linha (documento) ou Markdown de uma linha (título, item) vira
/// blocos. Texto corrido de uma linha — endereço copiado do navegador — fica
/// inline, como no Notion.
pub(crate) fn should_parse_paste(text: &str) -> bool {
    let text = text.trim();
    if text.is_empty() {
        return false;
    }
    text.contains('\n') || crate::markdown::looks_like_markdown(text)
}

fn is_markdown_path(path: &Path) -> bool {
    path.extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("md") || ext.eq_ignore_ascii_case("markdown"))
}

/// Inserts an image block at `index` (replacing an empty paragraph) and finds
/// the block that should receive the caret right after it.
///
/// Returns `(image_index, focus_block_id)`. A paragraph is appended when the
/// image ends the page so the user can keep typing without touching the mouse.
fn insert_image_block(
    blocks: &mut Vec<Block>,
    index: usize,
    asset_id: u64,
    ids: &mut IdGen,
) -> (usize, u64) {
    let replace = blocks
        .get(index)
        .is_some_and(|block| block.kind == BlockKind::Paragraph && block.text.trim().is_empty());
    let image_index = if replace {
        index
    } else {
        (index + 1).min(blocks.len())
    };

    let mut image = Block::new(ids.next(), BlockKind::Image);
    image.text = asset_id.to_string();
    if replace {
        blocks[image_index] = image;
    } else {
        blocks.insert(image_index, image);
    }

    let focus = if blocks
        .get(image_index + 1)
        .is_some_and(|block| block.kind.accepts_text())
    {
        blocks[image_index + 1].id
    } else {
        let id = ids.next();
        blocks.insert(image_index + 1, Block::new(id, BlockKind::Paragraph));
        id
    };
    (image_index, focus)
}

pub(crate) const IMAGE_REPLACE_TIMEOUT_SECS: f64 = 15.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ImagePasteTarget {
    Replace(u64),
    Insert(u64),
}

pub(crate) fn resolve_image_paste_target(
    focus: Focus,
    pending_replace: Option<u64>,
    expired: bool,
) -> Option<ImagePasteTarget> {
    let Focus::Block(block_id) = focus else {
        return None;
    };
    if !expired && pending_replace == Some(block_id) {
        Some(ImagePasteTarget::Replace(block_id))
    } else {
        Some(ImagePasteTarget::Insert(block_id))
    }
}

impl App {
    pub(crate) fn handle_paste(&mut self, ctx: &Context) {
        if self.pending_image_replace.is_some() && self.now > self.pending_image_replace_until {
            self.pending_image_replace = None;
        }
        if self.plain_paste_pending {
            if self.now > self.plain_paste_until {
                self.plain_paste_pending = false;
            } else {
                let has_paste = ctx.input(|input| {
                    input
                        .events
                        .iter()
                        .any(|event| matches!(event, egui::Event::Paste(_)))
                });
                if has_paste {
                    self.plain_paste_pending = false;
                    // Deixa o TextEdit focado receber o Event::Paste: e o
                    // "colar sem formatar", sem passar pelo parser de Markdown.
                    return;
                }
            }
        }
        let overlays_open = self.search.open
            || self.shortcuts_open
            || self.markdown_open
            || self.history_open
            || self.settings_open
            || self.image_viewer.is_some()
            || self.block_menu.is_some()
            || self.code_lang_menu.is_some()
            || self.page_menu.is_some()
            || self.emoji_picker.is_some()
            || self.slash.is_some()
            || self.confirm_delete.is_some()
            || self.trash_open
            || self.confirm_purge.is_some();
        if overlays_open {
            return;
        }
        // egui-winit turns Ctrl+V into `PasteImage` when the clipboard holds an
        // image and no usable text. Remove the event every frame so no widget
        // consumes it, and only turn it into a block for a focused block.
        let mut pasted_image: Option<Arc<egui::ColorImage>> = None;
        ctx.input_mut(|input| {
            input.events.retain(|event| {
                if let egui::Event::PasteImage(image) = event {
                    pasted_image = Some(image.clone());
                    false
                } else {
                    true
                }
            })
        });
        if let Some(image) = pasted_image
            && self.block_selection_range().is_none()
            && let Some(target) = resolve_image_paste_target(
                self.focus,
                self.pending_image_replace,
                self.now > self.pending_image_replace_until,
            )
        {
            self.pending_image_replace = None;
            match target {
                ImagePasteTarget::Replace(block_id) => self.replace_image(&image, block_id),
                ImagePasteTarget::Insert(block_id) => self.paste_image(&image, block_id),
            }
            return;
        }
        if self.pending_image_replace.is_some() {
            let mut discarded_text_paste = false;
            ctx.input_mut(|input| {
                input.events.retain(|event| {
                    if matches!(event, egui::Event::Paste(_)) {
                        discarded_text_paste = true;
                        false
                    } else {
                        true
                    }
                })
            });
            if discarded_text_paste {
                self.pending_image_replace = None;
                return;
            }
        }
        if self.block_selection_range().is_some() {
            let mut pasted = None;
            ctx.input_mut(|input| {
                input.events.retain(|event| {
                    if let egui::Event::Paste(text) = event {
                        pasted = Some(text.clone());
                        false
                    } else {
                        true
                    }
                })
            });
            if let Some(text) = pasted {
                self.paste_block_selection(&text);
            }
            return;
        }
        let Focus::Block(block_id) = self.focus else {
            return;
        };
        if self
            .index_of(block_id)
            .is_some_and(|index| !self.page.blocks[index].kind.accepts_text())
        {
            return;
        }
        // Preserve line breaks and the caret; the editor owns block splitting.
        ctx.input_mut(|input| {
            input.events.retain(|event| {
                if let egui::Event::Paste(text) = event
                    && text.contains('\n')
                {
                    self.pending_paste = Some((block_id, text.clone()));
                    false
                } else {
                    true
                }
            });
        });
        if self.pending_paste.is_some() {
            return;
        }
        let mut pasted: Option<String> = None;
        ctx.input(|input| {
            for event in &input.events {
                if let egui::Event::Paste(text) = event
                    && !input.modifiers.shift
                    && should_parse_paste(text)
                {
                    pasted = Some(text.clone());
                }
            }
        });
        ctx.input_mut(|input| {
            let mut kept = Vec::with_capacity(input.events.len());
            for event in std::mem::take(&mut input.events) {
                let keep = match &event {
                    egui::Event::Paste(text) => {
                        !(pasted.as_deref() == Some(text.as_str()) && !input.modifiers.shift)
                    }
                    _ => true,
                };
                if keep {
                    kept.push(event);
                }
            }
            input.events = kept;
        });
        let Some(text) = pasted else {
            return;
        };
        let Some(index) = self.index_of(block_id) else {
            return;
        };
        let drafts = markdown::parse_blocks(&text, true);
        if drafts.is_empty() {
            return;
        }

        self.begin_change();
        let block_is_empty = self.page.blocks[index].text.trim().is_empty();
        let mut blocks: Vec<Block> = drafts
            .into_iter()
            .map(|draft| draft.into_block(self.ids.next()))
            .collect();
        let insertion_index = if block_is_empty {
            self.page.blocks.remove(index);
            blocks.first().map(|_| index).unwrap_or(index)
        } else {
            index + 1
        };
        let mut at = insertion_index;
        for block in blocks.drain(..) {
            self.page.blocks.insert(at, block);
            at += 1;
        }
        if self.page.blocks.is_empty() {
            self.page
                .blocks
                .push(Block::new(self.ids.next(), BlockKind::Paragraph));
        }
        self.end_change();

        let last_id = self.page.blocks[at.saturating_sub(1).min(self.page.blocks.len() - 1)].id;
        let caret = self
            .page
            .blocks
            .iter()
            .find(|block| block.id == last_id)
            .map(|block| block.text.chars().count())
            .unwrap_or(0);
        self.focus = Focus::Block(last_id);
        self.pending = Some(PendingFocus {
            target: Focus::Block(last_id),
            range: Some((caret, caret)),
            select_all: false,
        });
        self.scroll_to = Some(last_id);
        self.toast("Markdown colado");
    }

    fn insert_image_data(
        &mut self,
        bytes: Vec<u8>,
        mime: &str,
        width: u32,
        height: u32,
        index: usize,
    ) -> Option<usize> {
        let Some(page_id) = self.current else {
            self.toast("Não foi possível inserir a imagem");
            return None;
        };
        // The assets foreign key needs a persisted page. Pages are saved when
        // they are opened or created, but keep the guard for blank states.
        let page_exists = self
            .store
            .as_ref()
            .and_then(|store| store.page_meta(page_id).ok().flatten())
            .is_some();
        if !page_exists {
            self.toast("Não foi possível inserir a imagem");
            return None;
        }

        self.begin_change();
        let asset = {
            let store = self.store.as_ref()?;
            store.insert_asset(page_id, mime, &bytes, width, height)
        };
        let asset_id = match asset {
            Ok(id) => id,
            Err(err) => {
                // The page was not touched yet, so history stays consistent.
                self.toast(format!("Erro ao salvar imagem: {err}"));
                return None;
            }
        };
        self.asset_sizes.insert(asset_id, (width, height));
        let (image_index, focus_id) =
            insert_image_block(&mut self.page.blocks, index, asset_id, &mut self.ids);
        self.end_change();
        self.focus = Focus::Block(focus_id);
        self.pending = Some(PendingFocus {
            target: Focus::Block(focus_id),
            range: Some((0, 0)),
            select_all: false,
        });
        self.scroll_to = Some(focus_id);
        Some(image_index)
    }

    fn image_asset_id(&self, block_id: u64) -> Option<u64> {
        let index = self.index_of(block_id)?;
        let block = &self.page.blocks[index];
        if block.kind != BlockKind::Image {
            return None;
        }
        block.text.parse::<u64>().ok()
    }

    fn copy_image(&mut self, block_id: u64) {
        match self.copy_image_inner(block_id) {
            Ok(()) => self.toast("Imagem copiada"),
            Err(err) => self.toast(format!("Não foi possível copiar a imagem: {err}")),
        }
    }

    fn copy_image_inner(&mut self, block_id: u64) -> Result<(), String> {
        let asset_id = self
            .image_asset_id(block_id)
            .ok_or_else(|| "imagem indisponível".to_owned())?;
        let asset = self
            .store
            .as_ref()
            .ok_or_else(|| "banco indisponível".to_owned())?
            .asset(asset_id)
            .map_err(|err| err.to_string())?
            .ok_or_else(|| "asset não encontrado".to_owned())?;
        let (rgba, width, height) = images::decode(&asset.bytes)?;
        let image = arboard::ImageData {
            width: width as usize,
            height: height as usize,
            bytes: std::borrow::Cow::Owned(rgba),
        };
        if self.clipboard.is_none() {
            let clipboard = arboard::Clipboard::new().map_err(|err| err.to_string())?;
            self.clipboard = Some(clipboard);
        }
        let result = self
            .clipboard
            .as_mut()
            .expect("clipboard initialized")
            .set_image(image);
        if let Err(err) = result {
            self.clipboard = None;
            return Err(err.to_string());
        }
        Ok(())
    }

    fn replace_image(&mut self, image: &egui::ColorImage, block_id: u64) {
        let Some(index) = self
            .index_of(block_id)
            .filter(|&i| self.page.blocks[i].kind == BlockKind::Image)
        else {
            return;
        };
        let (png, width, height) = match images::color_image_to_png(image) {
            Ok(encoded) => encoded,
            Err(_) => {
                self.toast("Não foi possível substituir a imagem");
                return;
            }
        };
        if let Err(err) = images::check_size(png.len()) {
            self.toast(err);
            return;
        }
        let Some(page_id) = self.current else {
            self.toast("Não foi possível substituir a imagem");
            return;
        };
        let page_exists = self
            .store
            .as_ref()
            .and_then(|store| store.page_meta(page_id).ok().flatten())
            .is_some();
        if !page_exists {
            self.toast("Não foi possível substituir a imagem");
            return;
        }

        self.begin_change();
        let asset = {
            let Some(store) = self.store.as_ref() else {
                return;
            };
            store.insert_asset(page_id, "image/png", &png, width, height)
        };
        let new_asset_id = match asset {
            Ok(id) => id,
            Err(err) => {
                self.toast(format!("Erro ao salvar imagem: {err}"));
                return;
            }
        };
        let old_asset_id = self.page.blocks[index].text.parse::<u64>().ok();
        self.page.blocks[index].text = new_asset_id.to_string();
        self.end_change();

        self.asset_sizes.insert(new_asset_id, (width, height));
        self.block_heights.remove(&block_id);
        if let Some(old_id) = old_asset_id {
            self.textures.remove(&old_id);
            self.broken_assets.remove(&old_id);
        }
        self.toast("Imagem substituída");
    }

    fn paste_image(&mut self, image: &egui::ColorImage, block_id: u64) {
        let Some(index) = self.index_of(block_id) else {
            return;
        };
        let (png, width, height) = match images::color_image_to_png(image) {
            Ok(encoded) => encoded,
            Err(_) => {
                self.toast("Não foi possível colar a imagem");
                return;
            }
        };
        if let Err(err) = images::check_size(png.len()) {
            self.toast(err);
            return;
        }
        self.insert_image_data(png, "image/png", width, height, index);
    }

    fn handle_files(&mut self, ctx: &Context) {
        self.file_hover = ctx.input(|input| !input.raw.hovered_files.is_empty());
        let dropped: Vec<PathBuf> = ctx.input(|input| {
            input
                .raw
                .dropped_files
                .iter()
                .map(|file| file.path().to_path_buf())
                .collect()
        });
        if !dropped.is_empty() {
            self.handle_dropped_paths(dropped);
        }
    }

    fn handle_dropped_paths(&mut self, paths: Vec<PathBuf>) {
        let mut last_image_index: Option<usize> = None;
        for path in paths {
            if is_markdown_path(&path) {
                self.import_markdown(path);
                last_image_index = None;
                continue;
            }
            if let Ok(meta) = std::fs::metadata(&path)
                && meta.len() > images::MAX_IMAGE_BYTES as u64
            {
                self.toast(images::check_size(images::MAX_IMAGE_BYTES + 1).unwrap_err());
                continue;
            }
            let bytes = match std::fs::read(&path) {
                Ok(bytes) => bytes,
                Err(err) => {
                    self.toast(format!("Não foi possível ler o arquivo: {err}"));
                    continue;
                }
            };
            let (bytes, mime, width, height) = match images::prepare_file(&bytes) {
                Ok(prepared) => prepared,
                Err(err) => {
                    self.toast(err);
                    continue;
                }
            };
            let index = last_image_index.unwrap_or_else(|| match self.focus {
                Focus::Block(id) => self.index_of(id).unwrap_or(self.page.blocks.len()),
                _ => self.page.blocks.len(),
            });
            if let Some(image_index) = self.insert_image_data(bytes, &mime, width, height, index) {
                last_image_index = Some(image_index);
            }
        }
    }

    pub fn after_frame(&mut self, ctx: &Context) {
        self.flush_history(false);

        let idle = self.now - self.last_edit;
        let focused = ctx.input(|input| input.focused);
        if self.dirty && (idle > 0.6 || (!focused && idle > 0.15)) {
            self.save_page_without_revision();
        }
        self.maybe_record_idle_revision();

        let title = if self.current.is_some() {
            format!("{} — Simion", self.title())
        } else {
            "Simion".to_owned()
        };
        if title != self.window_title {
            self.window_title = title.clone();
            ctx.send_viewport_cmd(ViewportCommand::Title(title));
        }

        if ctx.input(|input| input.viewport().close_requested()) {
            self.save_now();
        }

        let toast_active = self
            .toast
            .as_ref()
            .is_some_and(|toast| self.now < toast.until + 0.4);
        if toast_active || self.now - self.saved_flash < 1.6 {
            ctx.request_repaint_after(Duration::from_millis(120));
        } else if self.revision_pending && self.revision_due_at.is_finite() && self.now.is_finite()
        {
            let remaining = (self.revision_due_at - self.now).clamp(0.05, REVISION_DEBOUNCE_SECS);
            ctx.request_repaint_after(Duration::from_secs_f64(remaining));
        }
        if self
            .toast
            .as_ref()
            .is_some_and(|toast| self.now > toast.until + 0.4)
        {
            self.toast = None;
        }
    }

    // -----------------------------------------------------------------------
    // Frame
    // -----------------------------------------------------------------------

    fn handle_close_request(&mut self) {
        // eframe calls `on_exit`, but saving as soon as the user clicks the
        // close button is safer on every backend.
        self.save_now();
        if let Some(current) = self.current {
            self.persist_page_scroll(current);
        }
    }

    /// Faixa fina acima do editor para avisar sobre uma atualização.
    fn draw_update_banner(&mut self, ui: &mut Ui, actions: &mut Vec<Action>) {
        let p = self.palette;
        let status = self.update.status.clone();
        let dismissed = self.update.dismissed.clone();
        let visible = match &status {
            UpdateStatus::Available(release)
            | UpdateStatus::Downloading { release, .. }
            | UpdateStatus::Ready { release, .. }
            | UpdateStatus::Installing { release, .. } => {
                dismissed.as_deref() != Some(release.version.as_str())
            }
            // Erros só aparecem quando a checagem foi pedida pelo usuário.
            UpdateStatus::Error(_) => !self.update.auto,
            _ => false,
        };
        if !visible {
            return;
        }

        Panel::top("simion-update-banner")
            .frame(Frame::new().fill(p.accent_soft).inner_margin(Margin {
                left: 14,
                right: 14,
                top: 8,
                bottom: 8,
            }))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 9.0;
                    match &status {
                        UpdateStatus::Downloading { release, progress } => {
                            ui.label(
                                RichText::new(format!(
                                    "Nova versão v{} disponível",
                                    release.version
                                ))
                                .size(13.0)
                                .color(p.text)
                                .strong(),
                            );
                            ui.add(
                                ProgressBar::new(*progress)
                                    .desired_width(170.0)
                                    .desired_height(10.0)
                                    .fill(p.accent),
                            );
                            ui.label(
                                RichText::new(format!("{:.0}%", *progress * 100.0))
                                    .size(11.5)
                                    .color(p.muted),
                            );
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                if banner_dismiss(ui, &p) {
                                    actions.push(Action::DismissUpdate);
                                }
                            });
                        }
                        UpdateStatus::Ready { release, .. } => {
                            ui.label(
                                RichText::new(format!("Atualizar para v{}", release.version))
                                    .size(13.0)
                                    .color(p.text)
                                    .strong(),
                            );
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                let action = updater::update_action_label(&status)
                                    .unwrap_or("Abrir instalador");
                                if crate::ui::primary_button(ui, action, &p).clicked() {
                                    actions.push(Action::ApplyUpdate);
                                }
                                if banner_dismiss(ui, &p) {
                                    actions.push(Action::DismissUpdate);
                                }
                            });
                        }
                        UpdateStatus::Installing { release, .. } => {
                            ui.label(
                                RichText::new(format!("Instalando v{}", release.version))
                                    .size(13.0)
                                    .color(p.text)
                                    .strong(),
                            );
                            ui.label(
                                RichText::new(
                                    "O instalador pode pedir para fechar o Simion. \
                                     Quando terminar, clique em Reabrir.",
                                )
                                .size(11.5)
                                .color(p.muted),
                            );
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                let action = updater::update_action_label(&status)
                                    .unwrap_or("Reabrir Simion");
                                if crate::ui::primary_button(ui, action, &p).clicked() {
                                    actions.push(Action::Relaunch);
                                }
                                if banner_dismiss(ui, &p) {
                                    actions.push(Action::DismissUpdate);
                                }
                            });
                        }
                        UpdateStatus::Available(release) => {
                            ui.label(
                                RichText::new(format!(
                                    "Nova versão v{} disponível",
                                    release.version
                                ))
                                .size(13.0)
                                .color(p.text)
                                .strong(),
                            );
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                if crate::ui::primary_button(ui, "Baixar", &p).clicked() {
                                    actions.push(Action::StartDownload);
                                }
                                if banner_dismiss(ui, &p) {
                                    actions.push(Action::DismissUpdate);
                                }
                            });
                        }
                        UpdateStatus::Error(err) => {
                            ui.label(
                                RichText::new("Falha ao atualizar")
                                    .size(13.0)
                                    .color(p.danger)
                                    .strong(),
                            );
                            ui.label(RichText::new(err.clone()).size(11.5).color(p.muted));
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                if crate::ui::primary_button(ui, "Tentar de novo", &p).clicked() {
                                    actions.push(Action::CheckUpdates);
                                }
                                if banner_dismiss(ui, &p) {
                                    actions.push(Action::DismissUpdate);
                                }
                            });
                        }
                        _ => {}
                    }
                });
            });
    }

    fn draw_fatal(&mut self, ui: &mut Ui) {
        let p = self.palette;
        CentralPanel::default_margins()
            .frame(Frame::NONE.fill(p.bg))
            .show(ui, |ui| {
                ui.vertical_centered(|ui| {
                    ui.add_space(100.0);
                    ui.label(
                        RichText::new("Não foi possível abrir o banco de dados")
                            .size(22.0)
                            .color(p.text)
                            .strong(),
                    );
                    ui.add_space(8.0);
                    ui.label(
                        RichText::new(self.fatal.clone().unwrap_or_default())
                            .color(p.danger)
                            .size(13.0),
                    );
                    ui.add_space(10.0);
                    ui.label(
                        RichText::new("Verifique as permissões da pasta de dados do Simion.")
                            .color(p.muted)
                            .size(13.0),
                    );
                });
            });
    }
}

impl eframe::App for App {
    fn ui(&mut self, ui: &mut Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        self.now = ctx.input(|input| input.time);
        self.drain_update_messages(&ctx);

        if self.fatal.is_some() {
            self.ensure_style(&ctx);
            self.draw_fatal(ui);
            return;
        }

        self.ensure_style(&ctx);
        self.handle_files(&ctx);
        self.handle_paste(&ctx);
        self.handle_keys(&ctx);

        let mut actions: Vec<Action> = Vec::new();
        let p = self.palette;

        if self.sidebar_visible {
            let sidebar = Panel::left("simion-sidebar")
                .resizable(true)
                .default_size(252.0)
                .min_size(196.0)
                .max_size(420.0)
                .show_separator_line(false)
                .frame(Frame::new().fill(p.panel).inner_margin(Margin {
                    left: 10,
                    right: 8,
                    top: 10,
                    bottom: 8,
                }))
                .show(ui, |ui| {
                    self.sidebar(ui, &mut actions);
                });
            self.sidebar_rect = Some(sidebar.response.rect);
        } else {
            self.sidebar_rect = None;
        }

        self.draw_update_banner(ui, &mut actions);

        Panel::bottom("simion-status")
            .exact_size(28.0)
            .frame(Frame::new().fill(p.bg).inner_margin(Margin {
                left: 0,
                right: 0,
                top: 6,
                bottom: 4,
            }))
            .show(ui, |ui| {
                crate::editor::status_bar(self, ui);
            });

        CentralPanel::default_margins()
            .frame(Frame::NONE.fill(p.bg))
            .show(ui, |ui| {
                self.editor(ui, &mut actions);
            });

        self.apply_actions(actions, &ctx);

        let overlay_actions = self.overlays(&ctx);
        self.apply_actions(overlay_actions, &ctx);

        if ctx.input(|input| input.viewport().close_requested()) {
            self.handle_close_request();
        }

        self.after_frame(&ctx);
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        self.save_now();
        if let Some(current) = self.current {
            self.persist_page_scroll(current);
        }
        if let Some(store) = self.store.as_mut() {
            let _ = store.set_setting("last_page", &self.current.unwrap_or(0).to_string());
        }
    }

    /// Persiste o que o eframe guarda entre execucoes (issue #6).
    ///
    /// `window`/`egui_memory` sao gravados pelo proprio eframe quando a feature
    /// `persistence` esta ativa; aqui acrescentamos o estado do app que tambem
    /// deve sobreviver ao fechamento (zoom, tema e sidebar), para que reabrir o
    /// Simion devolva a mesma janela e o mesmo contexto de trabalho.
    fn save(&mut self, storage: &mut dyn eframe::Storage) {
        // A geometria da janela e gravada pelo proprio eframe (`persist_window`).
        // Aqui vai so o que ele nao conhece. O tema nao entra: ja esta em
        // `settings` no SQLite, restaurado por `boot`.
        eframe::set_value(storage, "simion_zoom", &self.zoom);
        eframe::set_value(storage, "simion_sidebar_visible", &self.sidebar_visible);
    }

    fn clear_color(&self, _visuals: &egui::Visuals) -> [f32; 4] {
        self.palette.bg.to_normalized_gamma_f32()
    }
}

fn unix_now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis()
        .min(i64::MAX as u128) as i64
}

fn page_scroll_key(id: PageId) -> String {
    format!("page_scroll:{id}")
}

fn parse_page_scroll(raw: Option<&str>) -> Option<f32> {
    let value = raw?.trim().parse::<f32>().ok()?;
    (value.is_finite() && value >= 0.0).then_some(if value == 0.0 { 0.0 } else { value })
}

fn banner_dismiss(ui: &mut Ui, p: &Palette) -> bool {
    ui.add(Button::new(RichText::new("Depois").size(12.5).color(p.muted)).frame(false))
        .clicked()
}

fn copy_rich_text_with(
    ctx: &Context,
    markdown: &str,
    try_html: impl FnOnce(String, String) -> bool,
) {
    let html = markdown::markdown_to_html(markdown);
    if !try_html(html, markdown.to_owned()) {
        ctx.copy_text(markdown.to_owned());
    }
}

fn slugify(title: &str) -> String {
    let mut out = String::new();
    let mut last_dash = false;
    for ch in title.chars() {
        if ch.is_alphanumeric() {
            for lower in ch.to_lowercase() {
                out.push(lower);
            }
            last_dash = false;
        } else if !last_dash && !out.is_empty() {
            out.push('-');
            last_dash = true;
        }
    }
    let trimmed = out.trim_matches('-').to_string();
    if trimmed.is_empty() {
        "pagina".to_owned()
    } else {
        trimmed.chars().take(60).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn collapsed_setting_round_trips_sorted() {
        let parsed = parse_collapsed_pages(Some(" 12,3, abc,,7 "));
        assert_eq!(parsed, HashSet::from([3, 7, 12]));
        assert_eq!(format_collapsed_pages(&parsed), "3,7,12");
        assert!(parse_collapsed_pages(None).is_empty());
        assert!(parse_collapsed_pages(Some("")).is_empty());
        assert_eq!(format_collapsed_pages(&HashSet::new()), "");
    }

    fn page_order(app: &App, parent: Option<PageId>) -> Vec<PageId> {
        let mut pages: Vec<&PageMeta> = app
            .pages
            .iter()
            .filter(|meta| meta.parent == parent)
            .collect();
        pages.sort_by_key(|meta| (meta.sort, meta.id));
        pages.into_iter().map(|meta| meta.id).collect()
    }

    fn test_meta(id: PageId, parent: Option<PageId>, sort: i64) -> PageMeta {
        PageMeta {
            id,
            parent,
            title: format!("P{id}"),
            icon: String::new(),
            favorite: false,
            sort,
            created_at: 0,
            updated_at: 0,
        }
    }

    /// App com raiz `A B C` e sem as paginas de exemplo do Store.
    fn seeded_root_app(label: &str) -> (App, PathBuf, PageId, PageId, PageId) {
        let mut path = std::env::temp_dir();
        path.push(format!(
            "simion-app-{label}-{}-{}.db",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let mut store = Store::open(&path).unwrap();
        for page in store.list_pages().unwrap() {
            store.delete_page(page.id).unwrap();
        }
        let now = unix_now();
        let a = store.create_page(None, "A", "", now).unwrap();
        let b = store.create_page(None, "B", "", now).unwrap();
        let c = store.create_page(None, "C", "", now).unwrap();

        let mut app = App::blank();
        app.store = Some(store);
        app.reload_pages();
        app.current = Some(b.id);
        (app, path, a.id, b.id, c.id)
    }

    #[test]
    fn format_bar_setting_defaults_off_and_survives_reopening() {
        let (mut app, path, ..) = seeded_root_app("format-bar-setting");
        let ctx = Context::default();
        app.boot();
        assert!(!app.format_bar_visible);
        assert_eq!(
            app.store.as_ref().unwrap().setting("format_bar").unwrap(),
            None
        );
        for (value, visible) in [("1", true), ("0", false)] {
            app.apply_action(Action::ToggleFormatBar, &ctx);
            assert_eq!(app.format_bar_visible, visible);
            assert_eq!(
                app.store
                    .as_ref()
                    .unwrap()
                    .setting("format_bar")
                    .unwrap()
                    .as_deref(),
                Some(value)
            );
            drop(app);
            app = App::blank();
            app.store = Some(Store::open(&path).unwrap());
            app.boot();
            assert_eq!(app.format_bar_visible, visible);
        }
        drop(app);
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn sidebar_order_defaults_to_manual_and_survives_reopening() {
        let (mut app, path, ..) = seeded_root_app("sidebar-order-setting");
        let ctx = Context::default();
        app.boot();
        assert!(!app.sidebar_recent);
        for (value, recent) in [("recent", true), ("manual", false)] {
            app.drag_page = app.current;
            app.apply_action(Action::ToggleSidebarOrder, &ctx);
            assert_eq!(app.sidebar_recent, recent);
            assert_eq!(app.drag_page, None);
            assert_eq!(
                app.store
                    .as_ref()
                    .unwrap()
                    .setting("sidebar_order")
                    .unwrap()
                    .as_deref(),
                Some(value)
            );
            drop(app);
            app = App::blank();
            app.store = Some(Store::open(&path).unwrap());
            app.boot();
            assert_eq!(app.sidebar_recent, recent);
        }
        drop(app);
        let _ = std::fs::remove_file(path);
    }

    /// Roda `handle_keys` com um ponteiro e uma tecla, mantendo um TextEdit
    /// (o titulo aberto) com o teclado, como no uso real.
    fn press_with_focus(
        app: &mut App,
        pointer: Pos2,
        focus: egui::Id,
        key: Key,
        modifiers: Modifiers,
    ) {
        let ctx = Context::default();
        ctx.memory_mut(|memory| memory.request_focus(focus));
        let input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, egui::vec2(900.0, 700.0))),
            events: vec![
                egui::Event::PointerMoved(pointer),
                egui::Event::Key {
                    key,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers,
                },
            ],
            ..Default::default()
        };
        let mut output = ctx.run_ui(input, |ui| app.handle_keys(ui.ctx()));
        output.textures_delta.clear();
    }

    fn title_focus_id(app: &App) -> egui::Id {
        egui::Id::unique(("simion-title", app.current.unwrap()))
    }

    /// Um frame completo do app, com sidebar e editor de verdade. Usado para
    /// conferir o caminho real (rect da sidebar + foco do titulo).
    fn real_ui_frame(ctx: &Context, app: &mut App, events: Vec<egui::Event>) {
        let input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, egui::vec2(900.0, 700.0))),
            events,
            ..Default::default()
        };
        let mut frame = eframe::Frame::_new_kittest();
        let mut output = ctx.run_ui(input, |ui| {
            <App as eframe::App>::ui(app, ui, &mut frame);
        });
        output.textures_delta.clear();
    }

    #[test]
    fn sidebar_alt_down_works_with_open_title_focused() {
        let (mut app, path, a, b, c) = seeded_root_app("sidebar-title-focus");
        let ctx = Context::default();
        crate::theme::install_fonts(&ctx);
        // Abrir a pagina atual pede foco no titulo, como o clique na linha faz.
        app.open_page(b);
        real_ui_frame(&ctx, &mut app, Vec::new());
        real_ui_frame(&ctx, &mut app, Vec::new());
        assert_eq!(app.focus, Focus::Title);
        assert!(ctx.memory(|memory| memory.focused()).is_some());
        let sidebar = app.sidebar_rect.expect("sidebar renderizada");
        assert!(sidebar.contains(Pos2::new(120.0, 120.0)));

        real_ui_frame(
            &ctx,
            &mut app,
            vec![
                egui::Event::PointerMoved(Pos2::new(120.0, 120.0)),
                egui::Event::Key {
                    key: Key::ArrowDown,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers: Modifiers::ALT,
                },
            ],
        );

        assert_eq!(page_order(&app, None), vec![a, c, b]);
        drop(app);
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn sidebar_alt_shift_moves_with_open_title_focused() {
        let (mut app, path, a, b, c) = seeded_root_app("sidebar-indent");
        let ctx = Context::default();
        crate::theme::install_fonts(&ctx);
        app.open_page(b);
        real_ui_frame(&ctx, &mut app, Vec::new());
        real_ui_frame(&ctx, &mut app, Vec::new());
        assert_eq!(app.focus, Focus::Title);
        let pointer = Pos2::new(120.0, 120.0);

        real_ui_frame(
            &ctx,
            &mut app,
            vec![
                egui::Event::PointerMoved(pointer),
                egui::Event::Key {
                    key: Key::ArrowUp,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers: Modifiers::ALT | Modifiers::SHIFT,
                },
            ],
        );
        // B vira a ultima filha do irmao anterior (A).
        assert_eq!(page_order(&app, Some(a)), vec![b]);
        assert_eq!(page_order(&app, None), vec![a, c]);

        real_ui_frame(
            &ctx,
            &mut app,
            vec![
                egui::Event::PointerMoved(pointer),
                egui::Event::Key {
                    key: Key::ArrowDown,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers: Modifiers::ALT | Modifiers::SHIFT,
                },
            ],
        );
        // Alt+Shift+↓ desfaz: B volta para a raiz, logo depois de A.
        assert_eq!(page_order(&app, Some(a)), Vec::<PageId>::new());
        assert_eq!(page_order(&app, None), vec![a, b, c]);

        drop(app);
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn sidebar_page_move_undo_redo_work_with_title_focused() {
        let (mut app, path, a, b, c) = seeded_root_app("sidebar-undo");
        let ctx = Context::default();
        crate::theme::install_fonts(&ctx);
        app.open_page(b);
        real_ui_frame(&ctx, &mut app, Vec::new());
        real_ui_frame(&ctx, &mut app, Vec::new());
        assert_eq!(app.focus, Focus::Title);
        let pointer = Pos2::new(120.0, 120.0);

        for (key, modifiers) in [
            (Key::ArrowDown, Modifiers::ALT),
            (Key::Z, Modifiers::COMMAND),
            (Key::Z, Modifiers::COMMAND | Modifiers::SHIFT),
        ] {
            real_ui_frame(
                &ctx,
                &mut app,
                vec![
                    egui::Event::PointerMoved(pointer),
                    egui::Event::Key {
                        key,
                        physical_key: None,
                        pressed: true,
                        repeat: false,
                        modifiers,
                    },
                ],
            );
            let expected = match (key, modifiers) {
                (Key::ArrowDown, _) => vec![a, c, b],
                (Key::Z, Modifiers::COMMAND) => vec![a, b, c],
                _ => vec![a, c, b],
            };
            assert_eq!(page_order(&app, None), expected);
        }

        drop(app);
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn sidebar_gestures_do_not_steal_alt_from_focused_editor() {
        let (mut app, path, a, b, c) = seeded_root_app("sidebar-editor-focus");
        let sidebar = Rect::from_min_size(Pos2::ZERO, egui::vec2(252.0, 700.0));
        app.sidebar_rect = Some(sidebar);
        app.focus = Focus::Title;
        let focus = title_focus_id(&app);

        // Ponteiro no editor e um TextEdit com o teclado: o gesto e do editor.
        press_with_focus(
            &mut app,
            Pos2::new(600.0, 300.0),
            focus,
            Key::ArrowDown,
            Modifiers::ALT,
        );
        assert_eq!(page_order(&app, None), vec![a, b, c]);

        // Ponteiro sobre a sidebar vence o foco do bloco: o usuario clicou na
        // arvore e Alt+setas move a pagina.
        let allowed_over_sidebar =
            sidebar_hotkeys_with_block_focus(&mut app, Pos2::new(120.0, 120.0));
        assert!(allowed_over_sidebar);

        // Fora da sidebar o bloco com o caret mantem Alt+setas para si.
        let allowed_outside = sidebar_hotkeys_with_block_focus(&mut app, Pos2::new(600.0, 300.0));
        assert!(!allowed_outside);

        drop(app);
        let _ = std::fs::remove_file(path);
    }

    /// Foco num bloco (caret no editor) e ponteiro em `pointer`; devolve o gate
    /// dos gestos da arvore.
    fn sidebar_hotkeys_with_block_focus(app: &mut App, pointer: Pos2) -> bool {
        let ctx = Context::default();
        ctx.memory_mut(|memory| memory.request_focus(egui::Id::unique(("simion-block", 7u64))));
        app.focus = Focus::Block(7);
        let input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, egui::vec2(900.0, 700.0))),
            events: vec![egui::Event::PointerMoved(pointer)],
            ..Default::default()
        };
        let mut allowed = true;
        let mut output = ctx.run_ui(input, |ui| {
            allowed = app.sidebar_hotkeys_allowed(ui.ctx());
        });
        output.textures_delta.clear();
        allowed
    }

    #[test]
    fn undo_index_uses_saved_position_not_raw_sort() {
        let mut app = App::blank();
        // Depois de mover C para cima: A(0), C(1), B(2).
        app.pages = vec![
            test_meta(1, None, 0),
            test_meta(3, None, 1),
            test_meta(2, None, 2),
        ];
        // C estava na posicao 2 antes do movimento.
        assert_eq!(
            app.index_for_spot(
                3,
                PageSpot {
                    parent: None,
                    sort: 2,
                    index: 2,
                }
            ),
            2
        );
        assert_eq!(
            app.index_for_spot(
                3,
                PageSpot {
                    parent: None,
                    sort: 0,
                    index: 0,
                }
            ),
            0
        );
        // Indice obsoleto (pagina removida) e limitado ao fim da lista.
        assert_eq!(
            app.index_for_spot(
                3,
                PageSpot {
                    parent: None,
                    sort: 99,
                    index: 99,
                }
            ),
            2
        );
    }

    #[test]
    fn undo_restores_moves_when_initial_sorts_are_not_zero_based() {
        let mut path = std::env::temp_dir();
        path.push(format!(
            "simion-app-undo-{}-{}.db",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let mut store = Store::open(&path).unwrap();
        for page in store.list_pages().unwrap() {
            store.delete_page(page.id).unwrap();
        }
        let now = unix_now();
        let pai = store.create_page(None, "Pai", "", now).unwrap();
        let a = store.create_page(Some(pai.id), "A", "", now).unwrap();
        let b = store.create_page(Some(pai.id), "B", "", now).unwrap();
        let c = store.create_page(Some(pai.id), "C", "", now).unwrap();
        // `create_page` usa MAX(sort)+1: as filhas nascem 1,2,3.
        assert_eq!((a.sort, b.sort, c.sort), (1, 2, 3));

        let mut app = App::blank();
        app.store = Some(store);
        app.reload_pages();
        app.current = Some(b.id);
        assert!(app.apply_page_gesture(b.id, |store| store.move_page_up(b.id)));
        assert_eq!(page_order(&app, Some(pai.id)), vec![b.id, a.id, c.id]);

        app.undo_page_move();
        assert_eq!(page_order(&app, Some(pai.id)), vec![a.id, b.id, c.id]);

        app.redo_page_move();
        assert_eq!(page_order(&app, Some(pai.id)), vec![b.id, a.id, c.id]);

        drop(app);
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn spell_settings_default_on_and_round_trip_through_sqlite() {
        let ctx = Context::default();
        let mut app = App::blank();
        app.store = Some(Store::open(Path::new(":memory:")).unwrap());
        app.boot();
        assert!(app.spell.enabled());
        assert_eq!(
            app.store
                .as_ref()
                .unwrap()
                .setting("spell_enabled")
                .unwrap(),
            None
        );

        app.apply_action(Action::SetSpellEnabled(false), &ctx);
        app.apply_action(Action::AddSpellWord("Calculetor".to_owned()), &ctx);
        let mut reopened = App::blank();
        reopened.store = app.store.take();
        reopened.boot();
        assert!(!reopened.spell.enabled());
        assert_eq!(reopened.spell.user_words_setting(), "calculetor");
        reopened.apply_action(Action::SetSpellEnabled(true), &ctx);
        reopened.boot();
        assert!(reopened.spell.enabled());
        assert_eq!(
            reopened
                .spell
                .ranges(1, BlockKind::Paragraph, "calculetor", 0.0, true)
                .0,
            &[],
        );
    }

    #[test]
    fn auto_update_parsing() {
        assert!(parse_auto_update(None));
        assert!(parse_auto_update(Some("1")));
        assert!(!parse_auto_update(Some("0")));
        assert!(!parse_auto_update(Some(" FALSE ")));
        assert_eq!(auto_update_value(true), "1");
        assert_eq!(auto_update_value(false), "0");
    }

    #[test]
    fn formats_last_check() {
        assert_eq!(format_check_time(0), "nunca");
        assert_eq!(format_check_time(86_399), "01/01/1970 23:59 UTC");
        assert_eq!(format_check_time(951_782_400), "29/02/2000 00:00 UTC");
        assert_eq!(format_check_time(1_700_000_000), "14/11/2023 22:13 UTC");
        assert_eq!(format_check_time(1_798_761_600), "01/01/2027 00:00 UTC");
    }

    #[test]
    fn truncates_in_the_middle() {
        assert_eq!(truncate_middle("abc", 10), "abc");
        assert_eq!(truncate_middle("abcdefghij", 5), "ab…ij");
        assert_eq!(truncate_middle("/home/ção/simion.db", 9).chars().count(), 9);
    }

    #[test]
    fn image_replaces_an_empty_paragraph() {
        let mut blocks = vec![Block::with_text(1, BlockKind::Paragraph, "")];
        let mut ids = IdGen::default();
        ids.observe(1);

        let (index, focus) = insert_image_block(&mut blocks, 0, 9, &mut ids);

        assert_eq!(index, 0);
        assert_eq!(
            blocks.iter().map(|block| block.kind).collect::<Vec<_>>(),
            vec![BlockKind::Image, BlockKind::Paragraph]
        );
        assert_eq!(blocks[0].text, "9");
        assert_eq!(blocks[0].lang, "");
        assert_eq!(focus, blocks[1].id);
    }

    #[test]
    fn image_after_text_inserts_and_creates_a_paragraph_at_the_end() {
        let mut blocks = vec![Block::with_text(1, BlockKind::Paragraph, "texto")];
        let mut ids = IdGen::default();
        ids.observe(1);

        let (index, focus) = insert_image_block(&mut blocks, 0, 12, &mut ids);

        assert_eq!(index, 1);
        assert_eq!(blocks[0].text, "texto");
        assert_eq!(blocks[1].kind, BlockKind::Image);
        assert_eq!(blocks[2].kind, BlockKind::Paragraph);
        assert_eq!(focus, blocks[2].id);
    }

    #[test]
    fn image_focuses_the_next_existing_text_block() {
        let mut blocks = vec![
            Block::with_text(1, BlockKind::Paragraph, "a"),
            Block::with_text(2, BlockKind::Heading2, "b"),
        ];
        let mut ids = IdGen::default();
        ids.observe(2);

        let (index, focus) = insert_image_block(&mut blocks, 0, 7, &mut ids);

        assert_eq!(index, 1);
        assert_eq!(
            blocks.iter().map(|block| block.kind).collect::<Vec<_>>(),
            vec![BlockKind::Paragraph, BlockKind::Image, BlockKind::Heading2]
        );
        assert_eq!(focus, 2);
    }

    #[test]
    fn image_replacing_an_empty_paragraph_focuses_the_existing_next_block() {
        let mut blocks = vec![
            Block::with_text(1, BlockKind::Paragraph, "   "),
            Block::with_text(2, BlockKind::Heading1, "depois"),
        ];
        let mut ids = IdGen::default();
        ids.observe(2);

        let (index, focus) = insert_image_block(&mut blocks, 0, 5, &mut ids);

        assert_eq!(index, 0);
        assert_eq!(blocks.len(), 2);
        assert_eq!(blocks[0].kind, BlockKind::Image);
        assert_eq!(blocks[1].kind, BlockKind::Heading1);
        assert_eq!(focus, 2);
    }

    #[test]
    fn dropped_images_insert_in_order_and_skip_invalid_or_oversized_files() {
        let (mut app, db_path, a, _b, _c) = seeded_root_app("drop-images");
        {
            let store = app.store.as_mut().unwrap();
            let meta = store.page_meta(a).unwrap().unwrap();
            store
                .save_page(&Page {
                    meta,
                    blocks: vec![
                        Block::with_text(1, BlockKind::Paragraph, "antes"),
                        Block::with_text(2, BlockKind::Paragraph, "depois"),
                    ],
                })
                .unwrap();
        }
        app.reload_pages();
        app.load_page_from_db(a);

        let dir = std::env::temp_dir().join(format!("simion-drop-test-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);

        let png_bytes = images::encode_png(&[255, 0, 0, 255, 0, 255, 0, 255], 2, 1).unwrap();
        let mut jpg_cursor = std::io::Cursor::new(Vec::new());
        image::DynamicImage::ImageRgb8(image::RgbImage::from_fn(3, 2, |x, y| {
            image::Rgb([(x * 50) as u8, (y * 80) as u8, 200])
        }))
        .write_to(&mut jpg_cursor, image::ImageFormat::Jpeg)
        .unwrap();
        let jpg_bytes = jpg_cursor.into_inner();

        let png_path = dir.join("primeira.png");
        let txt_path = dir.join("invalido.txt");
        let big_path = dir.join("gigante.png");
        let jpg_path = dir.join("segunda.jpg");
        let md_path = dir.join("nota-importada.md");

        std::fs::write(&png_path, &png_bytes).unwrap();
        std::fs::write(&txt_path, b"nao e imagem").unwrap();
        std::fs::write(&big_path, vec![0u8; images::MAX_IMAGE_BYTES + 1]).unwrap();
        std::fs::write(&jpg_path, &jpg_bytes).unwrap();
        std::fs::write(&md_path, b"# Ola\n\nTexto").unwrap();

        // 1. Com foco no primeiro bloco: insere as duas imagens na ordem entre "antes" e "depois",
        //    pulando o .txt e o arquivo > 10 MB sem abortar o lote.
        let first_id = app.page.blocks[0].id;
        app.focus = Focus::Block(first_id);
        app.handle_dropped_paths(vec![
            png_path.clone(),
            txt_path.clone(),
            big_path.clone(),
            jpg_path.clone(),
        ]);

        assert_eq!(
            app.page
                .blocks
                .iter()
                .map(|block| block.kind)
                .collect::<Vec<_>>(),
            vec![
                BlockKind::Paragraph,
                BlockKind::Image,
                BlockKind::Image,
                BlockKind::Paragraph,
            ]
        );
        assert_eq!(app.page.blocks[0].text, "antes");
        assert_eq!(app.page.blocks[3].text, "depois");
        let id1: u64 = app.page.blocks[1].text.parse().unwrap();
        let id2: u64 = app.page.blocks[2].text.parse().unwrap();
        let asset1 = app.store.as_ref().unwrap().asset(id1).unwrap().unwrap();
        let asset2 = app.store.as_ref().unwrap().asset(id2).unwrap().unwrap();
        assert_eq!(asset1.mime, "image/png");
        assert_eq!(asset1.bytes, png_bytes);
        assert_eq!((asset1.width, asset1.height), (2, 1));
        assert_eq!(asset2.mime, "image/jpeg");
        assert_eq!(asset2.bytes, jpg_bytes);
        assert_eq!((asset2.width, asset2.height), (3, 2));

        // 2. Arquivo > 10 MB sozinho: mostra toast de limite e nao grava novo asset.
        let count_before = app.asset_sizes.len();
        app.handle_dropped_paths(vec![big_path.clone()]);
        assert_eq!(app.asset_sizes.len(), count_before);
        assert_eq!(
            app.toast.as_ref().map(|t| t.text.as_str()),
            Some("Imagem muito grande (máx. 10 MB)")
        );

        // 3. Sem bloco focado: acrescenta imagem no fim da pagina atual.
        app.focus = Focus::None;
        app.handle_dropped_paths(vec![png_path.clone()]);
        assert_eq!(
            app.page
                .blocks
                .iter()
                .map(|block| block.kind)
                .collect::<Vec<_>>(),
            vec![
                BlockKind::Paragraph,
                BlockKind::Image,
                BlockKind::Image,
                BlockKind::Paragraph,
                BlockKind::Image,
                BlockKind::Paragraph,
            ]
        );

        // 4. .md continua sendo roteado para importacao de pagina.
        let pages_before = app.pages.len();
        app.handle_dropped_paths(vec![md_path.clone()]);
        assert_eq!(app.pages.len(), pages_before + 1);
        assert_eq!(app.page.meta.title, "nota-importada");

        drop(app);
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_file(&db_path);
    }
    #[test]
    fn search_options_default_off_and_survive_reopening() {
        let (mut app, path, ..) = seeded_root_app("search-options-setting");
        app.boot();
        assert!(!app.search.regex);
        assert!(!app.search.match_case);
        assert!(!app.search.whole_word);

        app.search.regex = true;
        app.search.whole_word = true;
        app.persist_search_options();

        drop(app);
        app = App::blank();
        app.store = Some(Store::open(&path).unwrap());
        app.boot();
        assert!(app.search.regex);
        assert!(!app.search.match_case);
        assert!(app.search.whole_word);

        app.search.regex = false;
        app.search.match_case = true;
        app.search.whole_word = false;
        app.persist_search_options();

        drop(app);
        app = App::blank();
        app.store = Some(Store::open(&path).unwrap());
        app.boot();
        assert!(!app.search.regex);
        assert!(app.search.match_case);
        assert!(!app.search.whole_word);

        drop(app);
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn open_search_hit_focuses_selects_and_scrolls_to_match() {
        let (mut app, path, a, b, _c) = seeded_root_app("open-search-hit");
        {
            let store = app.store.as_mut().unwrap();
            let mut meta_b = store.page_meta(b).unwrap().unwrap();
            meta_b.title = "Resumo da Ação".into();
            let mut blocks = Vec::new();
            for i in 0..60 {
                let text = if i == 50 {
                    "Pré ação pós".to_owned()
                } else {
                    format!("Parágrafo de enchimento número {i}")
                };
                blocks.push(Block::with_text(i + 1, BlockKind::Paragraph, text));
            }
            store
                .save_page(&Page {
                    meta: meta_b,
                    blocks,
                })
                .unwrap();
        }
        app.reload_pages();
        app.load_page_from_db(a);

        let ctx = Context::default();
        crate::theme::install_fonts(&ctx);
        real_ui_frame(&ctx, &mut app, Vec::new());

        // 1. Abrir hit em bloco distante de outra página.
        let hit = crate::store::SearchHit {
            page_id: b,
            title: "Resumo da Ação".into(),
            icon: String::new(),
            snippet: "Pré ação pós".into(),
            snippet_match: Some((4, 8)),
            block_ord: Some(50),
            match_chars: Some((4, 8)),
        };
        app.apply_action(Action::OpenSearchHit(hit.clone()), &ctx);
        assert_eq!(app.current, Some(b));
        let target_id = app.page.blocks[50].id;
        assert_eq!(app.focus, Focus::Block(target_id));
        assert_eq!(app.scroll_to, Some(target_id));
        assert_eq!(app.pending.as_ref().and_then(|p| p.range), Some((4, 8)));

        real_ui_frame(&ctx, &mut app, Vec::new());
        real_ui_frame(&ctx, &mut app, Vec::new());
        assert_eq!(app.focus, Focus::Block(target_id));
        let te_id = egui::Id::unique(("simion-block", target_id));
        let cursor = egui::text_edit::TextEditState::load(&ctx, te_id)
            .and_then(|s| s.cursor.char_range())
            .expect("seleção aplicada ao bloco");
        let lo = cursor.primary.index.0.min(cursor.secondary.index.0);
        let hi = cursor.primary.index.0.max(cursor.secondary.index.0);
        assert_eq!((lo, hi), (4, 8));
        // Verifica que o ScrollArea realmente rolou para baixo até o bloco 50 ficar visível na tela.
        let rect = app
            .block_rects
            .get(&target_id)
            .copied()
            .expect("bloco 50 renderizado");
        assert!(
            rect.top() >= 0.0 && rect.bottom() <= 700.0,
            "esperava bloco 50 visível no viewport 0..700 após scroll, veio {rect:?}"
        );

        // 2. Match no título na mesma página (caminho curto de open_page).
        let title_hit = crate::store::SearchHit {
            page_id: b,
            title: "Resumo da Ação".into(),
            icon: String::new(),
            snippet: String::new(),
            snippet_match: None,
            block_ord: None,
            match_chars: Some((10, 14)),
        };
        app.apply_action(Action::OpenSearchHit(title_hit), &ctx);
        assert_eq!(app.focus, Focus::Title);
        assert_eq!(app.pending.as_ref().and_then(|p| p.range), Some((10, 14)));
        real_ui_frame(&ctx, &mut app, Vec::new());
        let title_cursor = egui::text_edit::TextEditState::load(&ctx, title_focus_id(&app))
            .and_then(|s| s.cursor.char_range())
            .expect("seleção aplicada ao título");
        let lo = title_cursor
            .primary
            .index
            .0
            .min(title_cursor.secondary.index.0);
        let hi = title_cursor
            .primary
            .index
            .0
            .max(title_cursor.secondary.index.0);
        assert_eq!((lo, hi), (10, 14));

        // 3. Fallback quando o bloco não existe mais.
        let stale_hit = crate::store::SearchHit {
            page_id: b,
            title: "Resumo da Ação".into(),
            icon: String::new(),
            snippet: String::new(),
            snippet_match: None,
            block_ord: Some(999),
            match_chars: Some((2, 5)),
        };
        app.apply_action(Action::OpenSearchHit(stale_hit), &ctx);
        assert_eq!(app.focus, Focus::Title);
        assert_eq!(app.pending.as_ref().and_then(|p| p.range), None);

        drop(app);
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn scroll_speed_is_faster_than_the_egui_default() {
        let ctx = egui::Context::default();
        apply_scroll_speed(&ctx);
        let speed = ctx.options(|o| o.input_options.line_scroll_speed);
        assert_eq!(speed, SCROLL_LINE_POINTS);
        assert!(
            speed > 40.0,
            "a rodinha precisa ser mais rapida que o padrao do egui"
        );
    }

    #[test]
    fn emoji_picker_sets_icon_syncs_sidebar_and_persists_recents() {
        let (mut app, path, _a, b, _c) = seeded_root_app("emoji-recents");
        let ctx = Context::default();
        app.boot();
        app.load_page_from_db(b);

        // Emoji fora do catálogo (colagem livre) vira ícone no cabeçalho e na sidebar.
        app.apply_action(Action::SetPageIcon(" 🫠 ".to_owned()), &ctx);
        assert_eq!(app.page.meta.icon, "🫠");
        assert_eq!(
            app.pages
                .iter()
                .find(|meta| meta.id == b)
                .map(|meta| meta.icon.as_str()),
            Some("🫠")
        );
        assert_eq!(app.recent_emojis, vec!["🫠".to_owned()]);

        // Inserir mais 8 emojis mantém no máximo 8, na ordem mais recente primeiro.
        for emoji in ["🔥", "❤", "🌸", "🚀", "⭐", "🍕", "🐱", "🐶"] {
            app.apply_action(Action::SetPageIcon(emoji.to_owned()), &ctx);
        }
        assert_eq!(
            app.recent_emojis.len(),
            crate::emoji_data::RECENT_EMOJIS_LIMIT
        );
        assert_eq!(app.recent_emojis[0], "🐶");
        assert!(!app.recent_emojis.contains(&"🫠".to_owned()));

        // Remover ícone limpa a página sem apagar nem poluir `recent_emojis`.
        let before_remove = app.recent_emojis.clone();
        app.apply_action(Action::SetPageIcon(String::new()), &ctx);
        assert_eq!(app.page.meta.icon, "");
        assert_eq!(
            app.pages
                .iter()
                .find(|meta| meta.id == b)
                .map(|meta| meta.icon.as_str()),
            Some("")
        );
        assert_eq!(app.recent_emojis, before_remove);

        // Fechar e reabrir restaura `recent_emojis` a partir da tabela `settings`.
        drop(app);
        let mut reopened = App::blank();
        reopened.store = Some(Store::open(&path).unwrap());
        reopened.boot();
        assert_eq!(reopened.recent_emojis, before_remove);

        drop(reopened);
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn emoji_picker_typing_stays_open_escape_and_page_switch_reset_state() {
        let (mut app, path, a, b, _c) = seeded_root_app("emoji-picker-ui");
        let ctx = Context::default();
        crate::theme::install_fonts(&ctx);
        app.boot();
        app.load_page_from_db(a);

        // Abre o popover e confirma estado inicial padrão ("Todos").
        app.apply_action(Action::OpenEmojiPicker(Pos2::new(260.0, 120.0)), &ctx);
        assert!(app.emoji_picker.is_some());
        assert_eq!(app.emoji_category, crate::emoji_data::EmojiCategory::All);
        assert!(app.emoji_query.is_empty());
        assert!(app.emoji_custom.is_empty());

        // Um frame renderiza o popover e foca o campo de busca.
        real_ui_frame(&ctx, &mut app, Vec::new());
        assert!(app.emoji_picker.is_some());

        // Digitar texto no campo de busca não fecha o popover.
        real_ui_frame(&ctx, &mut app, vec![egui::Event::Text("fogo".to_owned())]);
        assert!(app.emoji_picker.is_some());
        assert_eq!(app.emoji_query, "fogo");

        // Esc fecha o popover e limpa o estado transitório.
        real_ui_frame(
            &ctx,
            &mut app,
            vec![egui::Event::Key {
                key: Key::Escape,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: Modifiers::NONE,
            }],
        );
        assert!(app.emoji_picker.is_none());
        assert!(app.emoji_query.is_empty());
        assert!(app.emoji_custom.is_empty());
        assert_eq!(app.emoji_category, crate::emoji_data::EmojiCategory::All);

        // Trocar de página limpa o estado do popover, mantendo `recent_emojis`.
        app.apply_action(Action::SetPageIcon("🔥".to_owned()), &ctx);
        app.apply_action(Action::OpenEmojiPicker(Pos2::new(260.0, 120.0)), &ctx);
        app.emoji_query = "flower".to_owned();
        app.emoji_custom = "🫠".to_owned();
        app.emoji_category = crate::emoji_data::EmojiCategory::Food;
        app.open_page(b);
        assert!(app.emoji_picker.is_none());
        assert!(app.emoji_query.is_empty());
        assert!(app.emoji_custom.is_empty());
        assert_eq!(app.emoji_category, crate::emoji_data::EmojiCategory::All);
        assert_eq!(app.recent_emojis, vec!["🔥".to_owned()]);

        drop(app);
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn resolve_image_paste_target_routes_replace_without_affecting_normal_paste() {
        // Ctrl+V comum sem pendente insere bloco normalmente.
        assert_eq!(
            resolve_image_paste_target(Focus::Block(10), None, false),
            Some(ImagePasteTarget::Insert(10))
        );
        // Pendente para outro bloco nao interfere no Ctrl+V no bloco focado.
        assert_eq!(
            resolve_image_paste_target(Focus::Block(10), Some(20), false),
            Some(ImagePasteTarget::Insert(10))
        );
        // Foco casando com pendente ativo roteia para substituicao.
        assert_eq!(
            resolve_image_paste_target(Focus::Block(20), Some(20), false),
            Some(ImagePasteTarget::Replace(20))
        );
        // Pendente expirado cai de volta para insercao normal.
        assert_eq!(
            resolve_image_paste_target(Focus::Block(20), Some(20), true),
            Some(ImagePasteTarget::Insert(20))
        );
        // Sem bloco focado nao cola imagem.
        assert_eq!(
            resolve_image_paste_target(Focus::None, Some(20), false),
            None
        );
        assert_eq!(
            resolve_image_paste_target(Focus::Title, Some(20), false),
            None
        );
    }

    fn sample_color_image(w: usize, h: usize, color: egui::Color32) -> Arc<egui::ColorImage> {
        Arc::new(egui::ColorImage::new([w, h], vec![color; w * h]))
    }

    #[test]
    fn replace_image_swaps_asset_without_inserting_block_and_preserves_normal_paste() {
        let (mut app, db_path, a, b, _c) = seeded_root_app("replace-image");
        let old_png = images::encode_png(&[255, 0, 0, 255, 255, 0, 0, 255], 2, 1).unwrap();
        let old_asset_id = {
            let store = app.store.as_mut().unwrap();
            let asset_id = store.insert_asset(a, "image/png", &old_png, 2, 1).unwrap();
            let meta = store.page_meta(a).unwrap().unwrap();
            store
                .save_page(&Page {
                    meta,
                    blocks: vec![
                        Block::with_text(1, BlockKind::Paragraph, "antes"),
                        Block::with_text(2, BlockKind::Image, asset_id.to_string()),
                        Block::with_text(3, BlockKind::Paragraph, "depois"),
                    ],
                })
                .unwrap();
            asset_id
        };
        app.reload_pages();
        app.load_page_from_db(a);

        let ctx = Context::default();
        crate::theme::install_fonts(&ctx);
        let para_id = app.page.blocks[0].id;
        let img_id = app.page.blocks[1].id;

        // Pre-popula textura e marca no cache de broken para confirmar limpeza na troca.
        assert!(app.ensure_texture(&ctx, old_asset_id));
        assert!(app.textures.contains_key(&old_asset_id));
        app.broken_assets.insert(old_asset_id);

        // 1. Iniciar substituicao foca o bloco de imagem e mostra o toast esperado.
        app.apply_action(Action::StartReplaceImage(img_id), &ctx);
        assert_eq!(app.pending_image_replace, Some(img_id));
        assert_eq!(app.focus, Focus::Block(img_id));
        assert_eq!(
            app.toast.as_ref().map(|t| t.text.as_str()),
            Some("Cole a nova imagem (Ctrl+V)")
        );

        // 2. Se o clipboard trouxer texto em vez de imagem, nada muda e o pending limpa.
        real_ui_frame(&ctx, &mut app, vec![egui::Event::Paste("texto".to_owned())]);
        assert_eq!(app.pending_image_replace, None);
        assert_eq!(app.page.blocks.len(), 3);
        assert_eq!(app.page.blocks[1].text, old_asset_id.to_string());

        // 3. Escape tambem cancela o pending sem alterar o bloco.
        app.apply_action(Action::StartReplaceImage(img_id), &ctx);
        assert_eq!(app.pending_image_replace, Some(img_id));
        real_ui_frame(
            &ctx,
            &mut app,
            vec![egui::Event::Key {
                key: Key::Escape,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: Modifiers::NONE,
            }],
        );
        assert_eq!(app.pending_image_replace, None);
        assert_eq!(app.page.blocks[1].text, old_asset_id.to_string());

        // 4. Colar imagem com pending ativo substitui no mesmo bloco (nao insere bloco novo).
        app.apply_action(Action::StartReplaceImage(img_id), &ctx);
        let new_img = sample_color_image(4, 3, egui::Color32::from_rgb(0, 128, 255));
        real_ui_frame(&ctx, &mut app, vec![egui::Event::PasteImage(new_img)]);

        assert_eq!(app.pending_image_replace, None);
        assert_eq!(app.page.blocks.len(), 3, "nao deve inserir bloco novo");
        assert_eq!(app.page.blocks[1].kind, BlockKind::Image);
        let new_asset_id: u64 = app.page.blocks[1].text.parse().unwrap();
        assert_ne!(new_asset_id, old_asset_id);
        assert_eq!(app.asset_sizes.get(&new_asset_id), Some(&(4, 3)));
        assert!(!app.textures.contains_key(&old_asset_id));
        assert!(!app.broken_assets.contains(&old_asset_id));
        let stored = app
            .store
            .as_ref()
            .unwrap()
            .asset(new_asset_id)
            .unwrap()
            .unwrap();
        assert_eq!(stored.mime, "image/png");
        assert_eq!((stored.width, stored.height), (4, 3));

        // 5. Undo restaura o asset antigo (troca ocorreu dentro de begin_change/end_change).
        app.undo();
        assert_eq!(app.page.blocks[1].text, old_asset_id.to_string());
        app.redo();
        assert_eq!(app.page.blocks[1].text, new_asset_id.to_string());

        // 6. Ctrl+V normal em um paragrafo continua inserindo um novo bloco de imagem.
        app.focus = Focus::Block(para_id);
        let extra_img = sample_color_image(5, 2, egui::Color32::from_rgb(10, 200, 30));
        real_ui_frame(&ctx, &mut app, vec![egui::Event::PasteImage(extra_img)]);
        assert_eq!(app.page.blocks.len(), 5);
        assert_eq!(app.page.blocks[1].kind, BlockKind::Image);
        assert_eq!(app.page.blocks[2].kind, BlockKind::Paragraph);
        assert_eq!(app.page.blocks[3].kind, BlockKind::Image);
        assert_eq!(app.page.blocks[3].text, new_asset_id.to_string());

        // 7. Trocar de pagina limpa pending_image_replace.
        let kept_img_id = app.page.blocks[3].id;
        app.apply_action(Action::StartReplaceImage(kept_img_id), &ctx);
        assert_eq!(app.pending_image_replace, Some(kept_img_id));
        app.open_page(b);
        assert_eq!(app.pending_image_replace, None);

        drop(app);
        let _ = std::fs::remove_file(db_path);
    }

    #[test]
    fn image_viewer_modal_caches_texture_blocks_editor_keys_and_closes() {
        let (mut app, db_path, a, b, _c) = seeded_root_app("image-viewer");
        let rgba = [20u8, 40, 60, 255].repeat(6);
        let png = images::encode_png(&rgba, 3, 2).unwrap();
        let asset_id = {
            let store = app.store.as_mut().unwrap();
            let asset_id = store.insert_asset(a, "image/png", &png, 3, 2).unwrap();
            let meta = store.page_meta(a).unwrap().unwrap();
            store
                .save_page(&Page {
                    meta,
                    blocks: vec![
                        Block::with_text(1, BlockKind::Paragraph, "ola"),
                        Block::with_text(2, BlockKind::Image, asset_id.to_string()),
                    ],
                })
                .unwrap();
            asset_id
        };
        app.reload_pages();
        app.load_page_from_db(a);

        let ctx = Context::default();
        crate::theme::install_fonts(&ctx);
        let img_block_id = app.page.blocks[1].id;

        assert!(app.textures.is_empty());
        app.apply_action(Action::OpenImageViewer(img_block_id), &ctx);
        assert_eq!(app.image_viewer, Some(asset_id));

        // Renderiza o modal: deve carregar e guardar a textura no cache.
        real_ui_frame(&ctx, &mut app, Vec::new());
        assert_eq!(app.image_viewer, Some(asset_id));
        let tex_id = app.textures.get(&asset_id).expect("textura carregada").id();

        // Segundo frame reutiliza a mesma textura e nao deixa teclas vazarem para o editor.
        real_ui_frame(
            &ctx,
            &mut app,
            vec![
                egui::Event::Text("x".to_owned()),
                egui::Event::Key {
                    key: Key::K,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers: Modifiers::COMMAND,
                },
            ],
        );
        assert_eq!(app.textures.get(&asset_id).unwrap().id(), tex_id);
        assert!(!app.search.open, "atalho nao deve vazar com modal aberto");
        assert_eq!(app.page.blocks[0].text, "ola");

        // Escape fecha o visualizador.
        real_ui_frame(
            &ctx,
            &mut app,
            vec![egui::Event::Key {
                key: Key::Escape,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: Modifiers::NONE,
            }],
        );
        assert_eq!(app.image_viewer, None);

        // Trocar de pagina tambem fecha o visualizador.
        app.apply_action(Action::OpenImageViewer(img_block_id), &ctx);
        assert_eq!(app.image_viewer, Some(asset_id));
        app.open_page(b);
        assert_eq!(app.image_viewer, None);

        drop(app);
        let _ = std::fs::remove_file(db_path);
    }

    #[test]
    fn copy_image_error_toasts_without_touching_text_clipboard() {
        let (mut app, db_path, a, _b, _c) = seeded_root_app("copy-image-err");
        {
            let store = app.store.as_mut().unwrap();
            let meta = store.page_meta(a).unwrap().unwrap();
            store
                .save_page(&Page {
                    meta,
                    blocks: vec![Block::with_text(1, BlockKind::Image, "999999")],
                })
                .unwrap();
        }
        app.reload_pages();
        app.load_page_from_db(a);

        let ctx = Context::default();
        let img_block_id = app.page.blocks[0].id;
        app.apply_action(Action::CopyImage(img_block_id), &ctx);
        let toast = app.toast.as_ref().map(|t| t.text.as_str()).unwrap_or("");
        assert!(
            toast.starts_with("Não foi possível copiar a imagem: "),
            "toast inesperado: {toast}"
        );

        drop(app);
        let _ = std::fs::remove_file(db_path);
    }

    fn rendered_texts(shapes: &[egui::epaint::ClippedShape]) -> Vec<String> {
        let mut out = Vec::new();
        fn visit(shape: &egui::Shape, out: &mut Vec<String>) {
            match shape {
                egui::Shape::Text(text) => out.push(text.galley.text().to_owned()),
                egui::Shape::Vec(children) => {
                    for child in children {
                        visit(child, out);
                    }
                }
                _ => {}
            }
        }
        for clipped in shapes {
            visit(&clipped.shape, &mut out);
        }
        out
    }

    #[test]
    fn block_menu_shows_image_items_only_for_image_blocks() {
        let (mut app, db_path, a, _b, _c) = seeded_root_app("block-menu-image");
        let rgba = [10u8, 20, 30, 255].repeat(4);
        let png = images::encode_png(&rgba, 2, 2).unwrap();
        let asset_id = {
            let store = app.store.as_mut().unwrap();
            let asset_id = store.insert_asset(a, "image/png", &png, 2, 2).unwrap();
            let meta = store.page_meta(a).unwrap().unwrap();
            store
                .save_page(&Page {
                    meta,
                    blocks: vec![
                        Block::with_text(1, BlockKind::Paragraph, "texto"),
                        Block::with_text(2, BlockKind::Image, asset_id.to_string()),
                    ],
                })
                .unwrap();
            asset_id
        };
        app.reload_pages();
        app.load_page_from_db(a);

        let ctx = Context::default();
        crate::theme::install_fonts(&ctx);
        let para_id = app.page.blocks[0].id;
        let img_id = app.page.blocks[1].id;
        assert_eq!(app.page.blocks[1].text, asset_id.to_string());

        let render_menu = |app: &mut App, block_id: u64| -> Vec<String> {
            app.apply_action(
                Action::OpenBlockMenu(block_id, Pos2::new(260.0, 180.0)),
                &ctx,
            );
            let mut last_texts = Vec::new();
            for _ in 0..2 {
                let input = egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, egui::vec2(900.0, 700.0))),
                    ..Default::default()
                };
                let mut frame = eframe::Frame::_new_kittest();
                let mut output = ctx.run_ui(input, |ui| eframe::App::ui(app, ui, &mut frame));
                output.textures_delta.clear();
                last_texts = rendered_texts(&output.shapes);
            }
            last_texts
        };

        let img_texts = render_menu(&mut app, img_id);
        for expected in [
            "Substituir imagem",
            "Ctrl+V",
            "Copiar imagem",
            "PNG",
            "Abrir em tamanho real",
            "Duplicar bloco",
            "Mover para cima",
            "Mover para baixo",
            "Excluir bloco",
        ] {
            assert!(
                img_texts.iter().any(|t| t == expected),
                "esperava '{expected}' no menu de imagem, veio: {img_texts:?}"
            );
        }
        assert!(
            !img_texts.iter().any(|t| t == "Copiar texto"),
            "menu de imagem nao deve mostrar 'Copiar texto'"
        );

        let para_texts = render_menu(&mut app, para_id);
        for expected in ["Transformar em", "Copiar texto", "Duplicar bloco"] {
            assert!(
                para_texts.iter().any(|t| t == expected),
                "esperava '{expected}' no menu de paragrafo, veio: {para_texts:?}"
            );
        }
        for unexpected in [
            "Substituir imagem",
            "Copiar imagem",
            "Abrir em tamanho real",
        ] {
            assert!(
                !para_texts.iter().any(|t| t == unexpected),
                "menu de paragrafo nao deve mostrar '{unexpected}'"
            );
        }

        drop(app);
        let _ = std::fs::remove_file(db_path);
    }

    #[test]
    fn copy_rich_text_falls_back_silently_to_egui_copy_text_without_clipboard() {
        let ctx = Context::default();
        let markdown = "**negrito** e *itálico*";
        let mut received: Option<(String, String)> = None;

        let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
            copy_rich_text_with(ui.ctx(), markdown, |html, plain| {
                received = Some((html, plain));
                false
            });
        });
        output.textures_delta.clear();

        assert_eq!(
            received,
            Some((
                "<strong>negrito</strong> e <em>itálico</em>".to_owned(),
                markdown.to_owned(),
            ))
        );
        assert!(
            output
                .platform_output
                .commands
                .iter()
                .any(|cmd| matches!(cmd, egui::OutputCommand::CopyText(t) if t == markdown)),
            "esperava fallback para OutputCommand::CopyText, veio: {:?}",
            output.platform_output.commands
        );
    }

    #[test]
    fn copy_rich_text_skips_egui_copy_text_when_html_clipboard_succeeds() {
        let ctx = Context::default();
        let markdown = "- item";
        let mut received: Option<(String, String)> = None;

        let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
            copy_rich_text_with(ui.ctx(), markdown, |html, plain| {
                received = Some((html, plain));
                true
            });
        });
        output.textures_delta.clear();

        assert_eq!(
            received,
            Some(("<ul><li>item</li></ul>".to_owned(), markdown.to_owned()))
        );
        assert!(
            !output
                .platform_output
                .commands
                .iter()
                .any(|cmd| matches!(cmd, egui::OutputCommand::CopyText(_))),
            "não deve sobrescrever o clipboard rico com CopyText quando set_html teve sucesso"
        );
    }

    #[test]
    fn app_copy_rich_text_fallback_leaves_no_toast_and_keeps_clipboard_none() {
        let (mut app, db_path, _a, _b, _c) = seeded_root_app("copy-rich-fallback");
        let ctx = Context::default();
        let markdown = "**oi**";

        let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
            app.copy_rich_text(ui.ctx(), markdown);
        });
        output.textures_delta.clear();

        assert!(app.toast.is_none(), "fallback deve ser silencioso");
        assert!(app.clipboard.is_none());
        assert!(
            output
                .platform_output
                .commands
                .iter()
                .any(|cmd| matches!(cmd, egui::OutputCommand::CopyText(t) if t == markdown))
        );

        drop(app);
        let _ = std::fs::remove_file(db_path);
    }

    #[test]
    fn page_scroll_saved_on_switch_and_restored_on_return() {
        let (mut app, db_path, a, b, c) = seeded_root_app("page-scroll-switch");
        app.current = None;

        app.load_page_from_db(a);
        assert_eq!(app.page_scroll_restore, None);
        assert_eq!(app.editor_scroll_offset, 0.0);
        assert!(!app.dirty);

        app.editor_scroll_offset = 412.5;
        app.open_page(b);
        assert_eq!(app.current, Some(b));
        assert_eq!(app.page_scroll_restore, None);
        assert_eq!(app.editor_scroll_offset, 0.0);
        assert!(!app.dirty);
        assert_eq!(
            app.store
                .as_ref()
                .unwrap()
                .setting(&page_scroll_key(a))
                .unwrap()
                .as_deref(),
            Some("412.5")
        );

        app.editor_scroll_offset = 88.0;
        app.open_page(a);
        assert_eq!(app.current, Some(a));
        assert_eq!(app.page_scroll_restore, Some(412.5));
        assert_eq!(app.editor_scroll_offset, 412.5);
        assert!(!app.dirty);
        assert_eq!(
            app.store
                .as_ref()
                .unwrap()
                .setting(&page_scroll_key(b))
                .unwrap()
                .as_deref(),
            Some("88")
        );

        // Unvisited page opens at top.
        app.open_page(c);
        assert_eq!(app.current, Some(c));
        assert_eq!(app.page_scroll_restore, None);
        assert_eq!(app.editor_scroll_offset, 0.0);

        // Missing page must not corrupt current scroll state.
        app.editor_scroll_offset = 175.0;
        app.load_page_from_db(999_999);
        assert_eq!(app.current, Some(c));
        assert_eq!(app.editor_scroll_offset, 175.0);
        assert_eq!(app.page_scroll_restore, None);
        assert_eq!(
            app.store
                .as_ref()
                .unwrap()
                .setting(&page_scroll_key(999_999))
                .unwrap(),
            None
        );

        drop(app);
        let _ = std::fs::remove_file(db_path);
    }

    #[test]
    fn page_scroll_persists_on_exit_and_survives_restart() {
        let (mut app, db_path, a, _b, _c) = seeded_root_app("page-scroll-exit");
        app.current = None;
        app.load_page_from_db(a);
        app.editor_scroll_offset = 640.25;
        assert!(!app.dirty);

        eframe::App::on_exit(&mut app, None);
        assert!(!app.dirty);
        assert_eq!(
            app.store
                .as_ref()
                .unwrap()
                .setting(&page_scroll_key(a))
                .unwrap()
                .as_deref(),
            Some("640.25")
        );

        drop(app);
        let mut reopened = App::blank();
        reopened.store = Some(Store::open(&db_path).unwrap());
        reopened.boot();
        assert_eq!(reopened.current, Some(a));
        assert_eq!(reopened.page_scroll_restore, Some(640.25));
        assert_eq!(reopened.editor_scroll_offset, 640.25);
        assert!(!reopened.dirty);

        drop(reopened);
        let _ = std::fs::remove_file(db_path);
    }

    #[test]
    fn page_scroll_ignores_invalid_values() {
        assert_eq!(parse_page_scroll(None), None);
        assert_eq!(parse_page_scroll(Some("")), None);
        assert_eq!(parse_page_scroll(Some("abc")), None);
        assert_eq!(parse_page_scroll(Some("-1")), None);
        assert_eq!(parse_page_scroll(Some("-0.5")), None);
        assert_eq!(parse_page_scroll(Some("NaN")), None);
        assert_eq!(parse_page_scroll(Some("inf")), None);
        assert_eq!(parse_page_scroll(Some("-inf")), None);
        assert_eq!(parse_page_scroll(Some("0")), Some(0.0));
        assert_eq!(parse_page_scroll(Some("-0.0")), Some(0.0));
        assert_eq!(parse_page_scroll(Some(" 123.5 ")), Some(123.5));

        let (mut app, db_path, a, _b, _c) = seeded_root_app("page-scroll-invalid");
        app.current = None;

        for bad in ["NaN", "inf", "-inf", "-42.0", "not-a-number", ""] {
            app.store
                .as_mut()
                .unwrap()
                .set_setting(&page_scroll_key(a), bad)
                .unwrap();
            app.load_page_from_db(a);
            assert_eq!(
                app.page_scroll_restore, None,
                "invalid value {bad:?} must not trigger restore"
            );
            assert_eq!(app.editor_scroll_offset, 0.0);
        }

        // Non-finite runtime offsets must not be persisted.
        app.store
            .as_mut()
            .unwrap()
            .set_setting(&page_scroll_key(a), "250")
            .unwrap();
        for bad in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            app.editor_scroll_offset = bad;
            app.persist_page_scroll(a);
            assert_eq!(
                app.store
                    .as_ref()
                    .unwrap()
                    .setting(&page_scroll_key(a))
                    .unwrap()
                    .as_deref(),
                Some("250")
            );
            assert!(!app.dirty);
        }

        drop(app);
        let _ = std::fs::remove_file(db_path);
    }

    #[test]
    fn save_now_records_revision_only_when_dirty_and_changed() {
        let (mut app, db_path, a, _b, _c) = seeded_root_app("save-now-revisions");
        app.current = None;
        app.load_page_from_db(a);

        // Sem alteracao (dirty=false), save_now nao cria revisao.
        assert!(!app.dirty);
        app.save_now();
        assert!(app.store.as_ref().unwrap().revisions(a).unwrap().is_empty());

        // Com dirty=true, save_now salva pagina e cria 1 revisao com Markdown dos blocos.
        app.page.meta.title = "Nota com histórico".to_owned();
        app.page.blocks = vec![
            Block::with_text(1, BlockKind::Heading1, "Título"),
            Block::with_text(2, BlockKind::Paragraph, "Olá **mundo**"),
            Block::with_text(3, BlockKind::Image, "42"),
        ];
        app.dirty = true;
        let expected_v1 = markdown::to_markdown(&app.page.blocks);
        app.save_now();

        assert!(!app.dirty);
        assert_eq!(app.page.meta.title, "Nota com histórico");
        assert_eq!(app.page.blocks[1].text, "Olá **mundo**");
        let revs = app.store.as_ref().unwrap().revisions(a).unwrap();
        assert_eq!(revs.len(), 1);
        assert_eq!(revs[0].content, expected_v1);
        assert_eq!(revs[0].size, expected_v1.len() as i64);
        assert!(revs[0].content.contains("![imagem](simion-asset:42)"));

        // Salvar novamente com o mesmo conteudo de blocos nao duplica revisao.
        app.dirty = true;
        app.save_now();
        let revs_after_same = app.store.as_ref().unwrap().revisions(a).unwrap();
        assert_eq!(revs_after_same.len(), 1);

        // Alterar o conteudo dos blocos e salvar cria segunda revisao com created_at maior.
        app.page.blocks[1].text = "Olá **mundo** editado".to_owned();
        app.dirty = true;
        let expected_v2 = markdown::to_markdown(&app.page.blocks);
        app.save_now();

        let revs_after_edit = app.store.as_ref().unwrap().revisions(a).unwrap();
        assert_eq!(revs_after_edit.len(), 2);
        assert_eq!(revs_after_edit[0].content, expected_v1);
        assert_eq!(revs_after_edit[1].content, expected_v2);
        assert_eq!(revs_after_edit[1].size, expected_v2.len() as i64);
        assert!(revs_after_edit[1].created_at > revs_after_edit[0].created_at);

        drop(app);
        let _ = std::fs::remove_file(db_path);
    }

    #[test]
    fn restore_revision_is_single_undo_step_and_preserves_title_and_icon() {
        let (mut app, db_path, a, _b, _c) = seeded_root_app("restore-revision-undo");
        app.current = None;
        app.load_page_from_db(a);

        // Grava v1.
        app.begin_change();
        app.page.meta.title = "Título original".to_owned();
        app.page.meta.icon = "📝".to_owned();
        app.page.blocks = vec![
            Block::with_text(app.ids.next(), BlockKind::Heading1, "Versão 1"),
            Block::with_text(app.ids.next(), BlockKind::Paragraph, "Conteúdo antigo"),
        ];
        app.end_change();
        app.save_now();

        let ts_v1 = app.store.as_ref().unwrap().revisions(a).unwrap()[0].created_at;

        // Edita para v2 (sem salvar ainda, para validar que restore_revision salva antes).
        app.begin_change();
        app.page.meta.title = "Título atual".to_owned();
        app.page.meta.icon = "🚀".to_owned();
        app.page.blocks = vec![
            Block::with_text(app.ids.next(), BlockKind::Heading1, "Versão 2"),
            Block::with_text(app.ids.next(), BlockKind::Paragraph, "Conteúdo novo"),
            Block::with_text(app.ids.next(), BlockKind::Bullet, "Item extra"),
        ];
        app.end_change();
        let pre_restore_texts: Vec<(BlockKind, String)> = app
            .page
            .blocks
            .iter()
            .map(|b| (b.kind, b.text.clone()))
            .collect();
        let undo_len_before = app.history.undo.len();

        // Restaura v1.
        app.restore_revision(ts_v1);

        assert!(app.dirty);
        assert_eq!(app.page.meta.title, "Título atual");
        assert_eq!(app.page.meta.icon, "🚀");
        assert_eq!(app.page.blocks.len(), 2);
        assert_eq!(app.page.blocks[0].kind, BlockKind::Heading1);
        assert_eq!(app.page.blocks[0].text, "Versão 1");
        assert_eq!(app.page.blocks[1].kind, BlockKind::Paragraph);
        assert_eq!(app.page.blocks[1].text, "Conteúdo antigo");
        assert_eq!(app.focus, Focus::Block(app.page.blocks[0].id));
        assert_eq!(app.cursors.get(&app.page.blocks[0].id), Some(&(0, 0)));
        assert_eq!(app.scroll_to, Some(app.page.blocks[0].id));
        assert_eq!(
            app.toast.as_ref().map(|t| t.text.as_str()),
            Some("Versão restaurada")
        );

        // O estado v2 pré-restauração foi salvo como revisão antes de substituir.
        let revs = app.store.as_ref().unwrap().revisions(a).unwrap();
        assert_eq!(revs.len(), 2);
        assert!(revs[1].content.contains("Conteúdo novo"));

        // Restauração adicionou exatamente 1 entrada no undo.
        assert_eq!(app.history.undo.len(), undo_len_before + 1);

        // Um único undo() volta ao estado pré-restauração (v2).
        app.undo();
        let after_undo_texts: Vec<(BlockKind, String)> = app
            .page
            .blocks
            .iter()
            .map(|b| (b.kind, b.text.clone()))
            .collect();
        assert_eq!(after_undo_texts, pre_restore_texts);

        drop(app);
        let _ = std::fs::remove_file(db_path);
    }

    #[test]
    fn restore_revision_keeps_existing_images_and_drops_orphans() {
        let (mut app, db_path, a, _b, _c) = seeded_root_app("restore-revision-images");
        app.current = None;
        app.load_page_from_db(a);

        let valid_asset = app
            .store
            .as_ref()
            .unwrap()
            .insert_asset(a, "image/png", &[1, 2, 3, 4], 320, 180)
            .unwrap();
        let missing_asset = valid_asset + 999;

        app.page.blocks = vec![
            Block::with_text(app.ids.next(), BlockKind::Paragraph, "Com imagem"),
            Block::with_text(app.ids.next(), BlockKind::Image, valid_asset.to_string()),
            Block::with_text(app.ids.next(), BlockKind::Image, missing_asset.to_string()),
        ];
        app.dirty = true;
        app.save_now();
        let ts_v1 = app.store.as_ref().unwrap().revisions(a).unwrap()[0].created_at;

        // Troca os blocos para outra versão.
        app.page.blocks = vec![Block::with_text(
            app.ids.next(),
            BlockKind::Paragraph,
            "Sem imagem",
        )];
        app.asset_sizes.clear();
        app.dirty = true;
        app.save_now();

        // Restaura v1: imagem existente sobrevive e órfã é descartada.
        app.restore_revision(ts_v1);
        assert_eq!(app.page.blocks.len(), 2);
        assert_eq!(app.page.blocks[0].kind, BlockKind::Paragraph);
        assert_eq!(app.page.blocks[0].text, "Com imagem");
        assert_eq!(app.page.blocks[1].kind, BlockKind::Image);
        assert_eq!(app.page.blocks[1].text, valid_asset.to_string());
        assert_eq!(app.asset_sizes.get(&valid_asset), Some(&(320, 180)));

        // Restaurar quando já está igual não duplica revisão espelho.
        let revs_before = app.store.as_ref().unwrap().revisions(a).unwrap().len();
        app.page.blocks = vec![Block::with_text(
            app.ids.next(),
            BlockKind::Paragraph,
            "Sem imagem",
        )];
        app.dirty = false;
        let ts_v2 = app.store.as_ref().unwrap().revisions(a).unwrap()[1].created_at;
        app.restore_revision(ts_v2);
        let revs_after = app.store.as_ref().unwrap().revisions(a).unwrap().len();
        assert_eq!(revs_after, revs_before);

        drop(app);
        let _ = std::fs::remove_file(db_path);
    }

    #[test]
    fn idle_revision_debounce_waits_60s_resets_on_edit_and_flushes_on_explicit_save() {
        let (mut app, db_path, a, b, _c) = seeded_root_app("idle-revision-debounce");
        app.current = None;
        app.now = 100.0;
        app.load_page_from_db(a);

        // Página sem alteração não cria revisão nem agenda pendência.
        assert!(!app.dirty);
        assert!(!app.revision_pending);
        app.set_theme(Mode::Dark);
        assert!(!app.dirty);
        assert!(!app.revision_pending);
        app.now += 120.0;
        app.maybe_record_idle_revision();
        assert!(app.store.as_ref().unwrap().revisions(a).unwrap().is_empty());

        // 1) Edita bloco e persiste sem revisão (autosave rápido): blocos vão pro SQLite,
        // mas nenhuma revisão nasce antes de 60 s.
        app.begin_change();
        app.page.blocks = vec![Block::with_text(
            app.ids.next(),
            BlockKind::Paragraph,
            "Versão 1",
        )];
        app.end_change();
        let expected_v1 = markdown::to_markdown(&app.page.blocks);
        app.save_page_without_revision();

        assert!(!app.dirty);
        assert!(app.revision_pending);
        let persisted = app.store.as_ref().unwrap().load_page(a).unwrap().unwrap();
        assert_eq!(persisted.blocks[0].text, "Versão 1");
        let saved_updated_at = persisted.meta.updated_at;
        assert!(app.store.as_ref().unwrap().revisions(a).unwrap().is_empty());

        // Avança 59 s: ainda 0 revisões.
        app.now += 59.0;
        app.maybe_record_idle_revision();
        assert!(app.revision_pending);
        assert!(app.store.as_ref().unwrap().revisions(a).unwrap().is_empty());

        // Marca cache de histórico como preenchido para verificar invalidação.
        app.history_revisions_page = Some(a);

        // Avança +1 s (60 s completos): 1 revisão com Markdown correto e sem alterar updated_at.
        app.now += 1.0;
        app.maybe_record_idle_revision();
        assert!(!app.revision_pending);
        assert_eq!(app.history_revisions_page, None);
        let revs = app.store.as_ref().unwrap().revisions(a).unwrap();
        assert_eq!(revs.len(), 1);
        assert_eq!(revs[0].content, expected_v1);
        let after_rev_page = app.store.as_ref().unwrap().load_page(a).unwrap().unwrap();
        assert_eq!(after_rev_page.meta.updated_at, saved_updated_at);

        // Chamadas repetidas (ou pendência com mesmo conteúdo) não duplicam.
        app.maybe_record_idle_revision();
        app.revision_pending = true;
        app.revision_due_at = app.now;
        app.maybe_record_idle_revision();
        assert_eq!(app.store.as_ref().unwrap().revisions(a).unwrap().len(), 1);

        // 2) Nova edição reinicia a janela de 60 s.
        app.begin_change();
        app.page.blocks[0].text = "Versão 2a".to_owned();
        app.end_change();
        app.save_page_without_revision();

        app.now += 40.0;
        app.maybe_record_idle_revision();
        assert_eq!(app.store.as_ref().unwrap().revisions(a).unwrap().len(), 1);

        // Nova edição antes de fechar 60 s (simulando edição direta via editor antes do autosave).
        app.page.blocks[0].text = "Versão 2b".to_owned();
        app.dirty = true;
        app.last_edit = app.now;
        let expected_v2b = markdown::to_markdown(&app.page.blocks);

        // Mesmo cruzando os 60 s da edição anterior, a edição recente adia a revisão.
        app.now += 25.0;
        app.maybe_record_idle_revision();
        assert_eq!(app.store.as_ref().unwrap().revisions(a).unwrap().len(), 1);

        // Persiste sem revisão e confirma nova janela cheia de 60 s.
        app.save_page_without_revision();
        app.now += 59.0;
        app.maybe_record_idle_revision();
        assert_eq!(app.store.as_ref().unwrap().revisions(a).unwrap().len(), 1);

        app.now += 1.0;
        app.maybe_record_idle_revision();
        let revs = app.store.as_ref().unwrap().revisions(a).unwrap();
        assert_eq!(revs.len(), 2);
        assert_eq!(revs[1].content, expected_v2b);
        assert!(!app.revision_pending);

        // 3) save_now() antes do prazo (Ctrl+S / fechamento) grava revisão na hora e limpa pendência.
        app.begin_change();
        app.page.blocks[0].text = "Versão 3".to_owned();
        app.end_change();
        let expected_v3 = markdown::to_markdown(&app.page.blocks);
        app.save_page_without_revision();
        assert!(!app.dirty);
        assert!(app.revision_pending);

        app.now += 10.0;
        app.save_now();
        assert!(!app.revision_pending);
        let revs = app.store.as_ref().unwrap().revisions(a).unwrap();
        assert_eq!(revs.len(), 3);
        assert_eq!(revs[2].content, expected_v3);

        // Avançar o tempo depois do save_now() não gera duplicata.
        app.now += 100.0;
        app.maybe_record_idle_revision();
        assert_eq!(app.store.as_ref().unwrap().revisions(a).unwrap().len(), 3);

        // 4) Troca de página após autosave rápido também grava a revisão pendente da página anterior
        // e não cria revisão na página de destino sem alterações.
        app.begin_change();
        app.page.blocks[0].text = "Versão 4".to_owned();
        app.end_change();
        let expected_v4 = markdown::to_markdown(&app.page.blocks);
        app.save_page_without_revision();
        assert!(!app.dirty);
        assert!(app.revision_pending);

        app.open_page(b);
        assert_eq!(app.current, Some(b));
        assert!(!app.dirty);
        assert!(!app.revision_pending);
        let revs_a = app.store.as_ref().unwrap().revisions(a).unwrap();
        assert_eq!(revs_a.len(), 4);
        assert_eq!(revs_a[3].content, expected_v4);

        app.now += 120.0;
        app.maybe_record_idle_revision();
        app.save_now();
        assert!(app.store.as_ref().unwrap().revisions(b).unwrap().is_empty());

        drop(app);
        let _ = std::fs::remove_file(db_path);
    }
}
