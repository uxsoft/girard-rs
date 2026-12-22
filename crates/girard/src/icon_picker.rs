//! The icon picker: a popover under an agent's or a project's icon that
//! suggests icons on its own (the project's own icon files, library icons
//! the model searched for, icons the model drew), takes a chosen or dropped
//! SVG or PNG, and applies a pick at once. Variant D of the design canvas.

use crate::design::px;
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    rc::Rc,
    sync::{LazyLock, Mutex},
};

use anyhow::{Result, anyhow};
use gpui_kit::assets::IconName as Lucide;
use gpui_kit::component::{
    ActiveTheme as _, Icon as KitIcon, Sizable as _,
    button::ButtonVariants as _,
    h_flex,
    input::{Input, InputEvent, InputState},
    popover::Popover,
    skeleton::Skeleton,
    v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::{
    agents::{Icon, IconChange},
    provider_hub::ProviderHub,
};

pub mod sources;

/// Grid columns, and tiles per row.
const COLUMNS: usize = 6;
const TILE: f32 = 46.;
const WIDTH: f32 = 344.;

/// What the icon is for, which is what suggestions are made from.
#[derive(Clone, Debug, PartialEq)]
pub enum IconTarget {
    Agent { name: String, model: Option<String> },
    Project { name: String, folder: PathBuf },
}

impl IconTarget {
    fn name(&self) -> &str {
        match self {
            Self::Agent { name, .. } | Self::Project { name, .. } => name.trim(),
        }
    }

    /// Identifies the suggestions for this target and `refine`.
    fn key(&self, refine: &str) -> String {
        match self {
            Self::Agent { name, model } => {
                format!(
                    "agent\0{}\0{}\0{refine}",
                    name.trim(),
                    model.as_deref().unwrap_or("")
                )
            }
            Self::Project { name, folder } => {
                format!("project\0{}\0{}\0{refine}", name.trim(), folder.display())
            }
        }
    }

    /// What the model is told; reads a project's README, so call it off the
    /// UI thread.
    fn context(&self, refine: &str) -> String {
        let mut context = match self {
            Self::Agent { name, model } => match model {
                Some(model) => format!("A coding agent named \"{}\" (runs {model}).", name.trim()),
                None => format!("A coding agent named \"{}\".", name.trim()),
            },
            Self::Project { name, folder } => {
                let mut s = format!("A software project named \"{}\".", name.trim());
                if let Some(readme) = sources::readme(folder, 1500) {
                    s.push_str("\n\nThe start of its README:\n");
                    s.push_str(&readme);
                }
                s
            }
        };
        if !refine.trim().is_empty() {
            context.push_str("\n\nThe user asks for: ");
            context.push_str(refine.trim());
        }
        context
    }
}

#[derive(Clone, Debug, PartialEq)]
enum Source {
    Folder(PathBuf),
    Library(String),
    Drawn,
}

/// A suggestion, with its rendered preview.
#[derive(Clone, Debug)]
struct Candidate {
    icon: Icon,
    preview: PathBuf,
    source: Source,
}

impl Candidate {
    fn new(icon: Icon, source: Source) -> Option<Self> {
        let preview = icon.preview().ok()?;
        Some(Self {
            icon,
            preview,
            source,
        })
    }

    fn label(&self) -> SharedString {
        match &self.source {
            Source::Folder(path) => path.display().to_string().into(),
            Source::Library(name) => format!("{name} · icon library").into(),
            Source::Drawn => "Drawn by AI".into(),
        }
    }
}

#[derive(Clone, Debug, Default)]
enum Loadable {
    #[default]
    Idle,
    Loading,
    Ready(Vec<Candidate>),
    /// Shown as a muted line in place of the row.
    Note(SharedString),
    Failed(SharedString),
}

/// Suggestions already made this run, by [`IconTarget::key`], so opening
/// the picker again asks nothing again.
#[derive(Default)]
struct Cached {
    library: Option<Vec<Candidate>>,
    drawn: Option<Vec<Candidate>>,
}

static CACHE: LazyLock<Mutex<HashMap<String, Cached>>> = LazyLock::new(Default::default);
static FOUND: LazyLock<Mutex<HashMap<PathBuf, Vec<Candidate>>>> = LazyLock::new(Default::default);

fn cached<T>(key: &str, f: impl FnOnce(&Cached) -> Option<T>) -> Option<T> {
    CACHE.lock().ok()?.get(key).and_then(f)
}

fn cache(key: &str, f: impl FnOnce(&mut Cached)) {
    if let Ok(mut cache) = CACHE.lock() {
        f(cache.entry(key.to_string()).or_default());
    }
}

/// Runs blocking work (file walks, SVG rendering, cache writes) on tokio's
/// blocking pool, so it never holds up the runtime's IO threads.
async fn blocking<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> Result<T> {
    tokio::task::spawn_blocking(f)
        .await
        .map_err(|err| anyhow!("{err}"))
}

/// Called with what the user picked. It must not update the picker.
pub type OnPick = Rc<dyn Fn(IconChange, &mut Window, &mut App)>;

pub struct IconPicker {
    target: IconTarget,
    hub: Entity<ProviderHub>,
    refine: Entity<InputState>,
    /// The icon in use, to mark its tile and offer Remove.
    current: Option<PathBuf>,
    found: Loadable,
    library: Loadable,
    drawn: Loadable,
    /// Suggestions shown are for this key.
    loaded: Option<String>,
    error: Option<SharedString>,
    on_pick: OnPick,
    /// One request per row: a newer one replaces, and so stops, the last.
    found_task: Option<Task<()>>,
    library_task: Option<Task<()>>,
    drawn_task: Option<Task<()>>,
    _subscription: Subscription,
}

impl IconPicker {
    pub fn new(
        target: IconTarget,
        current: Option<PathBuf>,
        hub: Entity<ProviderHub>,
        on_pick: OnPick,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let refine = crate::form::input("Refine: “a robot with a wrench”", "", false, window, cx);
        let subscription = cx.subscribe_in(&refine, window, |this, _, event, _, cx| {
            if let InputEvent::PressEnter { .. } = event {
                this.load(true, cx);
            }
        });
        Self {
            target,
            hub,
            refine,
            current,
            found: Loadable::Idle,
            library: Loadable::Idle,
            drawn: Loadable::Idle,
            loaded: None,
            error: None,
            on_pick,
            found_task: None,
            library_task: None,
            drawn_task: None,
            _subscription: subscription,
        }
    }

    /// Points the picker at `target`, such as an agent renamed meanwhile.
    pub fn set_target(&mut self, target: IconTarget, cx: &mut Context<Self>) {
        if self.target != target {
            if matches!((&self.target, &target), (IconTarget::Project { folder: a, .. }, IconTarget::Project { folder: b, .. }) if a != b)
            {
                self.found = Loadable::Idle;
            }
            self.target = target;
            cx.notify();
        }
    }

    pub fn set_current(&mut self, current: Option<PathBuf>, cx: &mut Context<Self>) {
        if self.current != current {
            self.current = current;
            cx.notify();
        }
    }

    /// Starts on whatever suggestions aren't there yet; `again` makes new
    /// ones for the refine text.
    pub fn load(&mut self, again: bool, cx: &mut Context<Self>) {
        self.error = None;
        if let IconTarget::Project { folder, .. } = &self.target
            && matches!(self.found, Loadable::Idle)
        {
            self.load_found(folder.clone(), cx);
        }
        let refine = self.refine.read(cx).value().to_string();
        let key = self.target.key(&refine);
        // A note or a failure is tried again: a provider may be connected,
        // or the network back, since.
        if !again && self.loaded.as_deref() == Some(key.as_str()) && self.settled() {
            return;
        }
        self.loaded = Some(key.clone());
        // Superseded requests stop.
        self.library_task = None;
        self.drawn_task = None;
        if self.target.name().is_empty() {
            self.library = Loadable::Note(match self.target {
                IconTarget::Agent { .. } => "Name the agent to get suggestions".into(),
                IconTarget::Project { .. } => "Name the project to get suggestions".into(),
            });
            self.drawn = Loadable::Idle;
            cx.notify();
            return;
        }
        let Some(endpoint) = self.hub.read(cx).utility_endpoint() else {
            self.library =
                Loadable::Note("Connect a provider in Settings to get suggestions".into());
            self.drawn = Loadable::Idle;
            cx.notify();
            return;
        };
        match cached(&key, |c| c.library.clone()) {
            Some(library) => self.library = Loadable::Ready(library),
            None => self.search(endpoint.clone(), key.clone(), refine.clone(), cx),
        }
        match cached(&key, |c| c.drawn.clone()) {
            Some(drawn) => self.drawn = Loadable::Ready(drawn),
            None => self.draw(endpoint, key, refine, cx),
        }
        cx.notify();
    }

    /// Whether the AI rows show suggestions, or are getting them.
    fn settled(&self) -> bool {
        let ok = |row: &Loadable| matches!(row, Loadable::Ready(_) | Loadable::Loading);
        ok(&self.library) && ok(&self.drawn)
    }

    /// Asks the model for keywords and searches the library with them.
    fn search(
        &mut self,
        endpoint: crate::provider_hub::UtilityEndpoint,
        key: String,
        refine: String,
        cx: &mut Context<Self>,
    ) {
        self.library = Loadable::Loading;
        let target = self.target.clone();
        let task = cx.spawn({
            let key = key.clone();
            async move |this, cx| {
                // Dropping the task (superseded, or the picker gone) stops it.
                let result = crate::runtime::on_tokio_cancellable(async move {
                    let context = blocking(move || target.context(&refine)).await?;
                    let keywords = sources::suggest_keywords(&endpoint, &context).await?;
                    let fetched = sources::search_library(&keywords).await?;
                    blocking(move || {
                        sources::valid_library(fetched)
                            .into_iter()
                            .filter_map(|(name, icon)| Candidate::new(icon, Source::Library(name)))
                            .collect::<Vec<_>>()
                    })
                    .await
                })
                .await;
                // Kept even if no longer shown, so coming back asks nothing.
                if let Ok(icons) = &result
                    && !icons.is_empty()
                {
                    cache(&key, |c| c.library = Some(icons.clone()));
                }
                this.update(cx, |this, cx| {
                    if this.loaded.as_deref() != Some(key.as_str()) {
                        return;
                    }
                    this.library = match result {
                        Ok(icons) if icons.is_empty() => {
                            Loadable::Note("The icon library had nothing for this".into())
                        }
                        Ok(icons) => Loadable::Ready(icons),
                        Err(err) => Loadable::Failed(
                            format!("Couldn't search the icon library: {err:#}").into(),
                        ),
                    };
                    cx.notify();
                })
                .ok();
            }
        });
        self.library_task = Some(task);
    }

    fn load_found(&mut self, folder: PathBuf, cx: &mut Context<Self>) {
        if let Some(found) = FOUND.lock().ok().and_then(|f| f.get(&folder).cloned()) {
            self.found = Loadable::Ready(found);
            return;
        }
        self.found = Loadable::Loading;
        let task = cx.spawn(async move |this, cx| {
            let scanned = folder.clone();
            // Walking the folder and rendering previews block: keep them off
            // the IO threads.
            let found = cx
                .background_executor()
                .spawn(async move {
                    sources::scan_folder(&scanned)
                        .into_iter()
                        .filter_map(|f| Candidate::new(f.icon, Source::Folder(f.path)))
                        .collect::<Vec<_>>()
                })
                .await;
            if let Ok(mut cache) = FOUND.lock() {
                cache.insert(folder, found.clone());
            }
            this.update(cx, |this, cx| {
                this.found = Loadable::Ready(found);
                cx.notify();
            })
            .ok();
        });
        self.found_task = Some(task);
    }

    /// Has the model draw icons for `refine`, the text `key` was made with.
    fn draw(
        &mut self,
        endpoint: crate::provider_hub::UtilityEndpoint,
        key: String,
        refine: String,
        cx: &mut Context<Self>,
    ) {
        self.drawn = Loadable::Loading;
        let target = self.target.clone();
        let task = cx.spawn(async move |this, cx| {
            let result = crate::runtime::on_tokio_cancellable(async move {
                let context = blocking(move || target.context(&refine)).await?;
                let svgs = sources::draw_icons(&endpoint, &context, sources::DRAWN).await?;
                blocking(move || {
                    sources::valid_drawn(svgs).map(|icons| {
                        icons
                            .into_iter()
                            .filter_map(|icon| Candidate::new(icon, Source::Drawn))
                            .collect::<Vec<_>>()
                    })
                })
                .await?
            })
            .await;
            if let Ok(icons) = &result {
                cache(&key, |c| c.drawn = Some(icons.clone()));
            }
            this.update(cx, |this, cx| {
                if this.loaded.as_deref() != Some(key.as_str()) {
                    return;
                }
                this.drawn = match result {
                    Ok(icons) => Loadable::Ready(icons),
                    Err(err) => Loadable::Failed(format!("Couldn't draw icons: {err:#}").into()),
                };
                cx.notify();
            })
            .ok();
        });
        self.drawn_task = Some(task);
    }

    fn draw_more(&mut self, cx: &mut Context<Self>) {
        let refine = self.refine.read(cx).value().to_string();
        let key = self.target.key(&refine);
        // The refine text changed since: suggest anew for it, like Enter.
        if self.loaded.as_deref() != Some(key.as_str()) {
            self.load(true, cx);
            return;
        }
        match self.hub.read(cx).utility_endpoint() {
            Some(endpoint) if !self.target.name().is_empty() => {
                self.draw(endpoint, key, refine, cx)
            }
            _ => return,
        }
        cx.notify();
    }

    fn apply(&mut self, change: IconChange, window: &mut Window, cx: &mut Context<Self>) {
        self.error = None;
        self.current = match &change {
            IconChange::Set(icon) => icon.preview().ok(),
            IconChange::Remove => None,
            IconChange::Keep => self.current.clone(),
        };
        cx.notify();
        (self.on_pick.clone())(change, window, cx);
    }

    /// Picks `change` as a tile or Remove would.
    #[cfg(test)]
    pub(crate) fn pick(&mut self, change: IconChange, window: &mut Window, cx: &mut Context<Self>) {
        self.apply(change, window, cx);
    }

    fn choose(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        choose_file(window, cx, |this: &mut Self, read, window, cx| match read {
            Ok(icon) => this.apply(IconChange::Set(icon), window, cx),
            Err(err) => {
                this.error = Some(format!("{err:#}").into());
                cx.notify();
            }
        });
    }

    /// Sets the first dropped file as the icon.
    fn dropped(&mut self, paths: &ExternalPaths, window: &mut Window, cx: &mut Context<Self>) {
        match read_dropped(paths.paths()) {
            Ok(icon) => self.apply(IconChange::Set(icon), window, cx),
            Err(err) => {
                self.error = Some(format!("{err:#}").into());
                cx.notify();
            }
        }
    }

    fn render_tile(
        &self,
        id: SharedString,
        candidate: &Candidate,
        cx: &Context<Self>,
    ) -> AnyElement {
        let theme = cx.theme();
        let brand = crate::design::brand(cx);
        let selected = self.current.as_ref() == Some(&candidate.preview);
        let icon = candidate.icon.clone();
        div()
            .id(id)
            .h(px(TILE))
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(9.))
            .cursor_pointer()
            .map(|d| {
                if selected {
                    d.border_2()
                        .border_color(brand.accent)
                        .bg(brand.accent_soft)
                } else {
                    d.border_1()
                        .border_color(theme.border)
                        .hover(|s| s.bg(theme.muted))
                }
            })
            .child(img(candidate.preview.clone()).size(px(24.)).rounded(px(5.)))
            .tooltip({
                let label = candidate.label();
                move |window, cx| {
                    gpui_kit::component::tooltip::Tooltip::new(label.clone()).build(window, cx)
                }
            })
            .on_click(cx.listener(move |this, _, window, cx| {
                this.apply(IconChange::Set(icon.clone()), window, cx)
            }))
            .into_any_element()
    }

    /// One section of the grid: its tiles, pulsing placeholders while it
    /// loads, or a line saying why it's empty.
    fn render_row(
        &self,
        name: &str,
        row: &Loadable,
        slots: usize,
        cx: &Context<Self>,
    ) -> Option<AnyElement> {
        let theme = cx.theme();
        let grid = || div().grid().grid_cols(COLUMNS as u16).gap(px(6.));
        Some(match row {
            Loadable::Idle => return None,
            Loadable::Loading => grid()
                .children((0..slots).map(|_| Skeleton::new().h(px(TILE)).rounded(px(9.))))
                .into_any_element(),
            Loadable::Ready(items) if items.is_empty() => return None,
            Loadable::Ready(items) => grid()
                .children(
                    items
                        .iter()
                        .enumerate()
                        .map(|(i, c)| self.render_tile(format!("icon-{name}-{i}").into(), c, cx)),
                )
                .into_any_element(),
            Loadable::Note(note) => div()
                .text_xs()
                .text_color(theme.muted_foreground)
                .child(note.clone())
                .into_any_element(),
            Loadable::Failed(error) => div()
                .text_xs()
                .text_color(theme.danger)
                .child(error.clone())
                .into_any_element(),
        })
    }

    /// Names the rows that show, in the order they show.
    fn caption(&self) -> Option<SharedString> {
        let has = |row: &Loadable| matches!(row, Loadable::Ready(items) if !items.is_empty());
        let folder = has(&self.found);
        let drawn = has(&self.drawn) || matches!(self.drawn, Loadable::Loading);
        let library = has(&self.library) || matches!(self.library, Loadable::Loading);
        match (folder, library, drawn) {
            (true, _, true) => {
                Some("First row: from the project folder · last row: drawn by AI".into())
            }
            (true, _, false) => Some("First row: from the project folder".into()),
            (false, true, true) => Some("Last row: drawn by AI · others: icon library".into()),
            _ => None,
        }
    }
}

impl Render for IconPicker {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let brand = crate::design::brand(cx);
        let can_draw = matches!(self.drawn, Loadable::Ready(_) | Loadable::Failed(_));
        v_flex()
            .id("icon-picker")
            .w(px(WIDTH))
            .gap(px(8.))
            .drag_over::<ExternalPaths>(|style, _, _, cx| {
                style.bg(cx.theme().drag_border.opacity(0.08))
            })
            .on_drop(cx.listener(|this, paths: &ExternalPaths, window, cx| {
                this.dropped(paths, window, cx)
            }))
            .child(
                Input::new(&self.refine).small().prefix(
                    KitIcon::new(Lucide::Sparkles)
                        .xsmall()
                        .text_color(brand.accent_text),
                ),
            )
            .children(self.render_row("folder", &self.found, COLUMNS, cx))
            .children(self.render_row("library", &self.library, sources::MAX_LIBRARY, cx))
            .children(self.render_row("drawn", &self.drawn, sources::DRAWN, cx))
            .children(self.caption().map(|caption| {
                div()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(caption)
            }))
            .children(
                self.error
                    .clone()
                    .map(|error| div().text_xs().text_color(theme.danger).child(error)),
            )
            .child(
                h_flex()
                    .pt(px(6.))
                    .gap(px(2.))
                    .border_t_1()
                    .border_color(theme.border)
                    .child(
                        crate::design::compact_button("icon-choose-file")
                            .ghost()
                            .icon(Lucide::Upload)
                            .label("Choose file…")
                            .tooltip(
                                "An SVG or PNG file; you can also drop one here or on the icon",
                            )
                            .on_click(cx.listener(|this, _, window, cx| this.choose(window, cx))),
                    )
                    .when(can_draw, |row| {
                        row.child(
                            crate::design::compact_button("icon-draw-more")
                                .ghost()
                                .icon(Lucide::Sparkles)
                                .label("Draw more")
                                .text_color(brand.accent_text)
                                .on_click(cx.listener(|this, _, _, cx| this.draw_more(cx))),
                        )
                    })
                    .child(div().flex_1())
                    .when(self.current.is_some(), |row| {
                        row.child(
                            crate::design::compact_button("icon-remove")
                                .ghost()
                                .label("Remove")
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.apply(IconChange::Remove, window, cx)
                                })),
                        )
                    }),
            )
    }
}

/// The icon at `face`, as a button that opens `picker` under it, takes a
/// dropped SVG or PNG, and shows a pencil while hovered.
pub fn icon_trigger(
    id: impl Into<SharedString>,
    face: AnyElement,
    size: f32,
    picker: Entity<IconPicker>,
    cx: &App,
) -> impl IntoElement {
    let id: SharedString = id.into();
    let brand = crate::design::brand(cx);
    let theme = cx.theme();
    let group: SharedString = format!("{id}-group").into();
    let open = picker.clone();
    let drop = picker.clone();
    let content = picker.clone();
    div()
        .id(SharedString::from(format!("{id}-drop")))
        .flex_shrink_0()
        .rounded(px(11.))
        .drag_over::<ExternalPaths>(move |style, _, _, _| {
            style.border_2().border_color(brand.accent)
        })
        .on_drop(move |paths: &ExternalPaths, window, cx| {
            let paths = paths.clone();
            drop.update(cx, |picker, cx| picker.dropped(&paths, window, cx));
        })
        .child(
            Popover::new(SharedString::from(format!("{id}-popover")))
                .anchor(Anchor::TopLeft)
                .on_open_change(move |is_open, _, cx| {
                    if *is_open {
                        open.update(cx, |picker, cx| picker.load(false, cx));
                    }
                })
                .trigger(
                    crate::design::button(id.clone())
                        .ghost()
                        .p_0()
                        .size(px(size + 4.))
                        .tooltip("Change icon")
                        .accessibility_label("Change icon")
                        .child(
                            div()
                                .group(group.clone())
                                .relative()
                                .size(px(size + 4.))
                                .flex()
                                .items_center()
                                .justify_center()
                                .rounded(px(11.))
                                .border_2()
                                .border_color(transparent_black())
                                .group_hover(group.clone(), |s| s.border_color(brand.accent))
                                .child(face)
                                .child(
                                    div()
                                        .absolute()
                                        .right(px(-4.))
                                        .bottom(px(-4.))
                                        .size(px(18.))
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .rounded(px(6.))
                                        .bg(theme.background)
                                        .border_1()
                                        .border_color(theme.border)
                                        .invisible()
                                        .group_hover(group, |s| s.visible())
                                        .child(
                                            KitIcon::new(Lucide::Pencil)
                                                .size(px(10.))
                                                .text_color(theme.muted_foreground),
                                        ),
                                ),
                        ),
                )
                .content(move |_, _, _| content.clone()),
        )
}

/// Asks for an SVG or PNG, then gives `then` the icon read from it.
pub fn choose_file<T: 'static>(
    window: &mut Window,
    cx: &mut Context<T>,
    then: impl FnOnce(&mut T, Result<Icon>, &mut Window, &mut Context<T>) + 'static,
) {
    let paths = cx.prompt_for_paths(PathPromptOptions {
        files: true,
        directories: false,
        multiple: false,
        prompt: Some("Choose icon".into()),
    });
    cx.spawn_in(window, async move |this, cx| {
        let Ok(Ok(Some(paths))) = paths.await else {
            return;
        };
        let Some(path) = paths.into_iter().next() else {
            return;
        };
        let read = Icon::read(&path);
        this.update_in(cx, |this, window, cx| then(this, read, window, cx))
            .ok();
    })
    .detach();
}

/// The icon in the first of `paths`, files dropped on a picker.
pub fn read_dropped(paths: &[PathBuf]) -> Result<Icon> {
    let path: &Path = paths
        .first()
        .ok_or_else(|| anyhow!("Drop an SVG or PNG file."))?;
    Icon::read(path)
}

#[cfg(test)]
mod tests {
    use super::{IconChange, IconPicker, IconTarget, Loadable, OnPick, ProviderHub};
    use gpui_kit::{
        AppContext as _, Context, Entity, ExternalPaths, IntoElement, Render, Styled as _,
        TestAppContext, VisualTestContext, Window, div,
    };
    use std::{cell::RefCell, rc::Rc};

    struct Host;

    impl Render for Host {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div().size_full()
        }
    }

    const SVG: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24"><rect width="24" height="24" rx="6" fill="#FFA500"/></svg>"##;

    fn picker(
        cx: &mut TestAppContext,
        target: IconTarget,
    ) -> (
        Entity<IconPicker>,
        Rc<RefCell<Vec<IconChange>>>,
        &mut VisualTestContext,
    ) {
        cx.update(|cx| {
            gpui_kit::init(cx);
            crate::design::init(cx);
        });
        let (_, cx) = cx.add_window_view(|window, cx| {
            let view = cx.new(|_| Host);
            gpui_kit::base::Root::new(view, window, cx)
        });
        let picks: Rc<RefCell<Vec<IconChange>>> = Rc::default();
        let seen = picks.clone();
        let picker = cx.update(|window, cx| {
            let hub = cx.new(ProviderHub::empty);
            let on_pick: OnPick = Rc::new(move |change, _, _| seen.borrow_mut().push(change));
            cx.new(|cx| IconPicker::new(target, None, hub, on_pick, window, cx))
        });
        (picker, picks, cx)
    }

    #[gpui_kit::test]
    fn a_dropped_file_becomes_the_icon(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("mine.svg");
        std::fs::write(&file, SVG).unwrap();
        let target = IconTarget::Agent {
            name: "Reviewer".into(),
            model: None,
        };
        let (picker, picks, cx) = picker(cx, target);
        cx.update(|window, cx| {
            picker.update(cx, |p, cx| {
                p.dropped(
                    &ExternalPaths(std::iter::once(file.clone()).collect()),
                    window,
                    cx,
                );
                assert!(p.current.is_some());
                assert!(p.error.is_none());
            })
        });
        assert!(
            matches!(picks.borrow().as_slice(), [IconChange::Set(icon)] if icon.bytes == SVG.as_bytes())
        );

        // A file that isn't an image says so in the picker, and changes nothing.
        let bad = dir.path().join("notes.txt");
        std::fs::write(&bad, "hello").unwrap();
        cx.update(|window, cx| {
            picker.update(cx, |p, cx| {
                p.dropped(
                    &ExternalPaths(std::iter::once(bad.clone()).collect()),
                    window,
                    cx,
                );
                assert!(p.error.is_some());
            })
        });
        assert_eq!(picks.borrow().len(), 1);
    }

    #[gpui_kit::test]
    fn says_why_there_are_no_suggestions(cx: &mut TestAppContext) {
        let target = IconTarget::Agent {
            name: "  ".into(),
            model: None,
        };
        let (picker, _, cx) = picker(cx, target);
        let note = |picker: &Entity<IconPicker>, cx: &mut VisualTestContext| {
            cx.update(|_, cx| match &picker.read(cx).library {
                Loadable::Note(note) => note.to_string(),
                other => format!("{other:?}"),
            })
        };
        cx.update(|_, cx| picker.update(cx, |p, cx| p.load(false, cx)));
        assert_eq!(note(&picker, cx), "Name the agent to get suggestions");

        // Named, but no provider to ask.
        cx.update(|_, cx| {
            picker.update(cx, |p, cx| {
                p.set_target(
                    IconTarget::Agent {
                        name: "Reviewer".into(),
                        model: None,
                    },
                    cx,
                );
                p.load(false, cx);
            })
        });
        assert_eq!(
            note(&picker, cx),
            "Connect a provider in Settings to get suggestions"
        );
        // A note is no reason not to try again on the next open: a provider
        // may be connected by then.
        cx.update(|_, cx| {
            picker.update(cx, |p, cx| {
                assert!(!p.settled());
                p.library = Loadable::Idle;
                p.load(false, cx);
                assert!(matches!(p.library, Loadable::Note(_)));
            })
        });

        // Draw more with refine text not yet submitted suggests for it
        // anew, under its own key.
        cx.update(|window, cx| {
            let refine = picker.read(cx).refine.clone();
            refine.update(cx, |input, cx| input.set_value("a cat", window, cx));
            picker.update(cx, |p, cx| {
                let before = p.loaded.clone();
                p.draw_more(cx);
                assert_ne!(p.loaded, before);
                assert_eq!(p.loaded, Some(p.target.key("a cat")));
            })
        });
    }

    #[gpui_kit::test]
    fn a_project_without_a_name_is_asked_for_one(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let target = IconTarget::Project {
            name: " ".into(),
            folder: dir.path().into(),
        };
        let (picker, _, cx) = picker(cx, target);
        cx.update(|_, cx| picker.update(cx, |p, cx| p.load(false, cx)));
        cx.update(|_, cx| match &picker.read(cx).library {
            Loadable::Note(note) => {
                assert_eq!(note.as_ref(), "Name the project to get suggestions")
            }
            other => panic!("{other:?}"),
        });
    }

    #[test]
    fn suggestions_are_kept_per_target_and_refinement() {
        let agent = |name: &str| IconTarget::Agent {
            name: name.into(),
            model: None,
        };
        assert_eq!(agent("A ").key(""), agent("A").key(""));
        assert_ne!(agent("A").key(""), agent("A").key("robot"));
        assert_ne!(agent("A").key(""), agent("B").key(""));
        assert!(
            agent("A")
                .context("a robot")
                .ends_with("The user asks for: a robot")
        );
    }
}
