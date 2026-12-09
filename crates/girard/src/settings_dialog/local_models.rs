//! Settings › Local models: Ollama's installed models with their sizes and a
//! delete each, downloads with their progress, and ollama.com's library to
//! search and download from.

use std::collections::HashMap;

use gpui_kit::component::{input::InputState, progress::Progress};
use providers::ollama::{LibraryModel, OllamaStatus};

use super::*;
use crate::{
    disk_usage::human_bytes,
    ollama_models::{OllamaEvent, OllamaModels, PullState},
};

const OLLAMA_DOWNLOAD: &str = "https://ollama.com/download";

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum LocalTab {
    #[default]
    Installed,
    Discover,
}

/// The section's own state in the dialog.
pub(super) struct LocalModelsForm {
    pub(super) models: Entity<OllamaModels>,
    pub(super) tab: LocalTab,
    search: Entity<InputState>,
    thinking: bool,
    vision: bool,
    fits: bool,
    /// The tag picked on each library model's card.
    picked: HashMap<String, String>,
    _subscriptions: Vec<Subscription>,
}

impl LocalModelsForm {
    pub(super) fn new(
        hub: &Entity<ProviderHub>,
        window: &mut Window,
        cx: &mut Context<SettingsDialog>,
    ) -> Self {
        let host = hub.read(cx).ollama_host();
        let models = crate::ollama_models::models(cx, &host);
        let search = cx.new(|cx| {
            InputState::new(window, cx).placeholder("Search ollama.com, or type a name:tag to pull")
        });
        let typed = cx.subscribe(&search, |this, input, event: &InputEvent, cx| {
            if let InputEvent::Change = event {
                let query = input.read(cx).value().to_string();
                this.local.models.update(cx, |m, cx| m.search(&query, cx));
            }
        });
        let observe = cx.observe(&models, |_, _, cx| cx.notify());
        // Agents' model lists follow what's installed.
        let changed = cx.subscribe(&models, |this, _, event: &OllamaEvent, cx| match event {
            OllamaEvent::ModelsChanged => this
                .hub
                .update(cx, |hub, cx| hub.refresh(providers::OLLAMA_ID, cx)),
        });
        Self {
            models,
            tab: LocalTab::default(),
            search,
            thinking: false,
            vision: false,
            fits: true,
            picked: HashMap::new(),
            _subscriptions: vec![typed, observe, changed],
        }
    }
}

/// `40960` tokens as `40K`.
fn context_label(tokens: u64) -> String {
    if tokens >= 1_000_000 {
        format!("{}M", tokens / 1_048_576)
    } else {
        format!("{}K", tokens.div_ceil(1024))
    }
}

/// `4 min` / `35 s` left.
fn eta_label(eta: std::time::Duration) -> String {
    let secs = eta.as_secs();
    if secs >= 3600 {
        format!("about {} h {} min left", secs / 3600, secs % 3600 / 60)
    } else if secs >= 90 {
        format!("about {} min left", secs.div_ceil(60))
    } else {
        format!("{secs} s left")
    }
}

fn chip(text: impl Into<SharedString>, theme: &Theme) -> Div {
    div()
        .px_1p5()
        .py_0p5()
        .rounded(theme.radius)
        .bg(theme.muted)
        .text_xs()
        .text_color(theme.muted_foreground)
        .whitespace_nowrap()
        .child(text.into())
}

/// The model's capabilities agents care about, as chips.
fn capability_chips<'a>(caps: impl IntoIterator<Item = &'a String>, theme: &Theme) -> Vec<Div> {
    caps.into_iter()
        .filter(|c| matches!(c.as_str(), "tools" | "thinking" | "vision"))
        .map(|c| chip(c.clone(), theme))
        .collect()
}

impl SettingsDialog {
    pub(super) fn render_local_models(
        &mut self,
        theme: &Theme,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let models = self.local.models.clone();
        models.update(cx, |m, cx| m.watch(cx));
        let (running, status) = {
            let m = models.read(cx);
            (m.running(), m.status().cloned())
        };
        let header = self.render_local_header(theme, cx);
        let body = match status {
            None => h_flex()
                .gap_2()
                .text_sm()
                .text_color(theme.muted_foreground)
                .child(Spinner::new().xsmall())
                .child("Looking for Ollama…")
                .into_any_element(),
            Some(status) if !status.is_running() => self.render_ollama_missing(status, theme, cx),
            Some(_) => match self.local.tab {
                LocalTab::Installed => self.render_installed(theme, cx),
                LocalTab::Discover => self.render_discover(theme, window, cx),
            },
        };
        v_flex()
            .gap_3()
            .child(header)
            .when(running, |d| d.child(self.render_disk_strip(theme, cx)))
            .children(
                self.local
                    .models
                    .read(cx)
                    .error
                    .clone()
                    .map(|e| div().text_xs().text_color(theme.danger).child(e)),
            )
            .child(body)
            .into_any_element()
    }

    fn render_local_header(&self, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let m = self.local.models.read(cx);
        let host = providers::ollama::display_host(m.host());
        let (dot, line) = match m.status() {
            None => (theme.muted_foreground, "Checking…".to_string()),
            Some(OllamaStatus::Running { version }) => (
                theme.success,
                if version.is_empty() {
                    format!("Ollama running · {host}")
                } else {
                    format!("Ollama running · {host} · v{version}")
                },
            ),
            Some(OllamaStatus::NotRunning { installed: true }) => {
                (theme.warning, format!("Ollama not running · {host}"))
            }
            Some(OllamaStatus::NotRunning { installed: false }) => {
                (theme.muted_foreground, "Ollama not installed".to_string())
            }
            Some(OllamaStatus::Unreachable(_)) => {
                (theme.danger, format!("Can't reach Ollama · {host}"))
            }
        };
        let running = m.running();
        let count = m.installed().len();
        let tab = self.local.tab;
        let segment = |id: &'static str, label: String, which: LocalTab, cx: &mut Context<Self>| {
            crate::design::segment(id, tab == which, cx)
                .label(label)
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.local.tab = which;
                    cx.notify();
                }))
        };
        h_flex()
            .gap_3()
            .justify_between()
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .gap_0p5()
                    .child(div().text_sm().text_color(theme.muted_foreground).child(
                        "Run open models on this computer with Ollama, and give them to agents.",
                    ))
                    .child(
                        h_flex()
                            .gap_1p5()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child(div().size(px(6.)).rounded_full().bg(dot))
                            .child(line),
                    ),
            )
            .when(running, |d| {
                d.child(
                    crate::design::segmented(cx)
                        .child(segment(
                            "local-installed",
                            format!("Installed · {count}"),
                            LocalTab::Installed,
                            cx,
                        ))
                        .child(segment(
                            "local-discover",
                            "Discover".into(),
                            LocalTab::Discover,
                            cx,
                        )),
                )
            })
            .into_any_element()
    }

    fn render_disk_strip(&self, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let m = self.local.models.read(cx);
        let used = m.used();
        let mut line = format!("Models use {}", human_bytes(used));
        let mut share = None;
        if let Some(disk) = m.disk() {
            line.push_str(&format!(" · {} free", human_bytes(disk.free)));
            if disk.total > 0 {
                share = Some((used as f32 / disk.total as f32 * 100.).clamp(0.5, 100.));
            }
        }
        if m.total_ram() > 0 {
            line.push_str(&format!(" · {} memory", human_bytes(m.total_ram())));
        }
        h_flex()
            .gap_3()
            .text_xs()
            .text_color(theme.muted_foreground)
            .child(
                Icon::new(gpui_kit::assets::IconName::HardDrive)
                    .size(px(14.))
                    .text_color(theme.muted_foreground),
            )
            .child(div().flex_shrink_0().child(line))
            .children(share.map(|share| {
                div().flex_1().min_w(px(60.)).child(
                    Progress::new("local-disk")
                        .value(share)
                        .color(theme.muted_foreground)
                        .accessibility_label("Disk used by models"),
                )
            }))
            .into_any_element()
    }

    /// Ollama isn't installed, running or reachable: what to do about it.
    fn render_ollama_missing(
        &self,
        status: OllamaStatus,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let m = self.local.models.read(cx);
        let host = m.host().to_string();
        let checking = m.checking();
        let problem = status.problem(&host).unwrap_or_default();
        let (title, color) = match status {
            OllamaStatus::NotRunning { installed: false } => {
                ("Ollama isn't installed", theme.muted_foreground)
            }
            OllamaStatus::NotRunning { installed: true } => ("Ollama isn't running", theme.warning),
            _ => ("Can't reach Ollama", theme.danger),
        };
        let installed = !matches!(status, OllamaStatus::NotRunning { installed: false });
        v_flex()
            .gap_2()
            .p_3()
            .rounded(theme.radius_lg)
            .border_1()
            .border_color(theme.border)
            .child(
                h_flex()
                    .gap_2()
                    .child(div().size(px(6.)).rounded_full().bg(color))
                    .child(div().text_sm().font_semibold().child(title)),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(problem),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child("Girard checks again every few seconds while this page is open. Agents on local models can't start until Ollama runs."),
            )
            .child(
                h_flex()
                    .gap_1()
                    .when(!installed, |d| {
                        d.child(
                            crate::design::compact_button("get-ollama")
                                .icon(IconName::ExternalLink)
                                .label("Get Ollama")
                                .xsmall()
                                .secondary()
                                .on_click(|_, _, _| crate::launch::open_url(OLLAMA_DOWNLOAD)),
                        )
                    })
                    .child(
                        crate::design::compact_button("check-ollama")
                            .label("Check again")
                            .xsmall()
                            .ghost()
                            .loading(checking)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.local.models.update(cx, |m, cx| m.refresh(cx))
                            })),
                    ),
            )
            .into_any_element()
    }

    fn render_installed(&self, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let (pulls, installed) = {
            let m = self.local.models.read(cx);
            let pulls: Vec<String> = m.pulls().iter().map(|p| p.name.clone()).collect();
            (pulls, m.installed().to_vec())
        };
        let mut rows: Vec<AnyElement> = pulls
            .iter()
            .map(|name| self.render_pull_row(name, theme, cx))
            .collect();
        for model in &installed {
            rows.push(self.render_installed_row(model, theme, cx));
        }
        if rows.is_empty() {
            return v_flex()
                .gap_2()
                .items_start()
                .child(
                    div()
                        .text_sm()
                        .text_color(theme.muted_foreground)
                        .child("No models yet. Find one that suits agents in Discover."),
                )
                .child(
                    crate::design::compact_button("open-discover")
                        .label("Discover models")
                        .xsmall()
                        .secondary()
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.local.tab = LocalTab::Discover;
                            cx.notify();
                        })),
                )
                .into_any_element();
        }
        let rows: Vec<AnyElement> = rows
            .into_iter()
            .enumerate()
            .map(|(ix, row)| {
                div()
                    .when(ix > 0, |d| d.border_t_1().border_color(theme.border))
                    .child(row)
                    .into_any_element()
            })
            .collect();
        v_flex()
            .rounded(theme.radius_lg)
            .border_1()
            .border_color(theme.border)
            .children(rows)
            .into_any_element()
    }

    fn render_installed_row(
        &self,
        model: &crate::ollama_models::Installed,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let name = model.model.name.clone();
        let tools = model.details.tools();
        let deleting = self.local.models.read(cx).deleting(&name);
        let mut facts: Vec<String> = Vec::new();
        if !model.model.parameter_size.is_empty() {
            facts.push(model.model.parameter_size.clone());
        }
        if !model.model.quantization.is_empty() {
            facts.push(model.model.quantization.clone());
        }
        let mut chips = capability_chips(&model.details.capabilities, theme);
        if let Some(ctx) = model.details.context_length {
            chips.push(chip(context_label(ctx), theme));
        }
        let used_by = agents_using(&name, cx);
        let delete_name = name.clone();
        h_flex()
            .id(SharedString::from(format!("local-model-{name}")))
            .px_3()
            .py_2()
            .gap_3()
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .gap_0p5()
                    .child(
                        div()
                            .text_sm()
                            .font_family(theme.mono_font_family.clone())
                            .when(!tools, |d| d.text_color(theme.muted_foreground))
                            .truncate()
                            .child(name.clone()),
                    )
                    .child(
                        h_flex()
                            .gap_1p5()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child(facts.join(" · "))
                            .when(!tools, |d| {
                                d.child(
                                    h_flex()
                                        .gap_1()
                                        .text_color(theme.warning)
                                        .child(
                                            Icon::new(IconName::TriangleAlert)
                                                .size(px(12.))
                                                .text_color(theme.warning),
                                        )
                                        .child("No tools · not for agents"),
                                )
                            }),
                    ),
            )
            .child(h_flex().gap_1().flex_wrap().children(chips))
            .child(
                div()
                    .w(px(64.))
                    .flex_shrink_0()
                    .text_sm()
                    .text_right()
                    .child(human_bytes(model.model.size)),
            )
            .child(
                crate::design::compact_button(SharedString::from(format!("delete-{name}")))
                    .icon(gpui_kit::assets::IconName::Trash)
                    .xsmall()
                    .ghost()
                    .loading(deleting)
                    .tooltip("Delete")
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.confirm_delete_model(&delete_name, used_by.clone(), window, cx)
                    })),
            )
            .into_any_element()
    }

    fn confirm_delete_model(
        &mut self,
        name: &str,
        used_by: Vec<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let size = self
            .local
            .models
            .read(cx)
            .find(name)
            .map(|m| human_bytes(m.model.size))
            .unwrap_or_default();
        let mut confirm = crate::confirm::Confirm::new(format!("Delete {name}?"), "Delete").item(
            gpui_kit::assets::IconName::HardDrive,
            format!("Frees {size}"),
        );
        for agent in &used_by {
            confirm = confirm.item(
                gpui_kit::assets::IconName::Bot,
                format!("{agent} uses it and won't start until you pick another model"),
            );
        }
        let models = self.local.models.downgrade();
        let name = name.to_string();
        confirm.irreversible().open(window, cx, move |_, cx| {
            models.update(cx, |m, cx| m.delete(&name, cx)).ok();
            true
        });
    }

    fn render_pull_row(&self, name: &str, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let m = self.local.models.read(cx);
        let Some(pull) = m.pull_of(name) else {
            return div().into_any_element();
        };
        let name = name.to_string();
        let (line, color, value) = match &pull.state {
            PullState::Queued => (
                "Waiting to download".to_string(),
                theme.muted_foreground,
                None,
            ),
            PullState::Running => {
                let p = &pull.progress;
                let mut line = if p.total > 0 {
                    format!(
                        "Downloading · {} of {}",
                        human_bytes(p.completed),
                        human_bytes(p.total)
                    )
                } else {
                    format!("Downloading · {}", p.status)
                };
                if let Some(rate) = pull.rate() {
                    line.push_str(&format!(" · {}/s", human_bytes(rate as u64)));
                }
                if let Some(eta) = pull.eta() {
                    line.push_str(&format!(" · {}", eta_label(eta)));
                }
                let progress = crate::design::progress(cx).text;
                (line, progress, p.fraction())
            }
            PullState::Failed(error) => (format!("Couldn't download: {error}"), theme.danger, None),
        };
        let failed = matches!(pull.state, PullState::Failed(_));
        let (retry, cancel, dismiss) = (name.clone(), name.clone(), name.clone());
        h_flex()
            .id(SharedString::from(format!("local-pull-{name}")))
            .px_3()
            .py_2()
            .gap_3()
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .gap_1()
                    .child(
                        div()
                            .text_sm()
                            .font_family(theme.mono_font_family.clone())
                            .child(name.clone()),
                    )
                    .child(div().text_xs().text_color(color).child(line))
                    .children(value.map(|v| {
                        Progress::new(SharedString::from(format!("pull-{name}")))
                            .value(v * 100.)
                            .color(crate::design::brand(cx).accent)
                            .accessibility_label(format!("Downloading {name}"))
                    })),
            )
            .when(failed, |d| {
                d.child(
                    crate::design::compact_button(SharedString::from(format!("retry-{name}")))
                        .label("Retry")
                        .xsmall()
                        .secondary()
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.local.models.update(cx, |m, cx| m.pull(&retry, cx))
                        })),
                )
                .child(
                    crate::design::compact_button(SharedString::from(format!("dismiss-{name}")))
                        .label("Dismiss")
                        .xsmall()
                        .ghost()
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.local
                                .models
                                .update(cx, |m, cx| m.dismiss(&dismiss, cx))
                        })),
                )
            })
            .when(!failed, |d| {
                d.child(
                    crate::design::compact_button(SharedString::from(format!("cancel-{name}")))
                        .label("Cancel")
                        .xsmall()
                        .secondary()
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.local.models.update(cx, |m, cx| m.cancel(&cancel, cx))
                        })),
                )
            })
            .into_any_element()
    }

    fn render_discover(
        &mut self,
        theme: &Theme,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        // The bundled picks show before anything is typed.
        let (ran, searching) = {
            let s = self.local.models.read(cx).search_state();
            (s.ran, s.searching)
        };
        if !ran && !searching {
            self.local.models.update(cx, |m, cx| m.search("", cx));
        }
        let query = self.local.search.read(cx).value().to_string();
        let exact = providers::ollama::exact_name(&query);
        let filter = |id: &'static str, label: &'static str, on: bool, cx: &mut Context<Self>| {
            let button = crate::design::compact_button(id).label(label).xsmall();
            let button = if on {
                button.primary().icon(IconName::Check)
            } else {
                button.secondary()
            };
            button.on_click(cx.listener(move |this, _, _, cx| {
                match id {
                    "filter-thinking" => this.local.thinking = !this.local.thinking,
                    "filter-vision" => this.local.vision = !this.local.vision,
                    _ => this.local.fits = !this.local.fits,
                }
                cx.notify();
            }))
        };
        let (thinking, vision, fits) = (self.local.thinking, self.local.vision, self.local.fits);
        let controls = h_flex()
            .gap_1()
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .child(Input::new(&self.local.search).small().cleanable(true)),
            )
            .child(filter("filter-thinking", "Thinking", thinking, cx))
            .child(filter("filter-vision", "Vision", vision, cx))
            .child(filter("filter-fits", "Fits in memory", fits, cx));

        let m = self.local.models.read(cx);
        let search = m.search_state();
        let results: Vec<LibraryModel> = search
            .results
            .iter()
            .filter(|r| r.has("tools"))
            .filter(|r| !thinking || r.has("thinking"))
            .filter(|r| !vision || r.has("vision"))
            .filter(|r| {
                !fits
                    || r.tags
                        .iter()
                        .any(|t| m.size_of(&r.name, &t.tag).is_none_or(|size| m.fits(size)))
            })
            .cloned()
            .collect();
        let offline = search.offline;
        let searching = search.searching;
        let note = if searching {
            Some("Searching ollama.com…".to_string())
        } else if offline {
            Some("ollama.com couldn't be searched, so these are Girard's own picks.".to_string())
        } else if query.trim().is_empty() {
            Some("Tool-capable models that suit agents. Search for more on ollama.com.".to_string())
        } else if results.is_empty() {
            Some("No tool-capable models match.".to_string())
        } else {
            None
        };
        let cards: Vec<AnyElement> = results
            .iter()
            .map(|r| self.render_library_card(r, theme, cx))
            .collect();
        let (left, right): (Vec<_>, Vec<_>) = cards
            .into_iter()
            .enumerate()
            .partition(|(ix, _)| ix % 2 == 0);
        let column = |cards: Vec<(usize, AnyElement)>| {
            v_flex()
                .flex_1()
                .min_w_0()
                .gap_2()
                .children(cards.into_iter().map(|(_, c)| c))
        };
        v_flex()
            .gap_3()
            .child(controls)
            .children(exact.map(|(name, tag)| {
                let full = format!("{name}:{tag}");
                let pull = full.clone();
                h_flex()
                    .gap_2()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(
                        div()
                            .flex_1()
                            .child(format!("Pull {full} straight from Ollama's library.")),
                    )
                    .child(
                        crate::design::compact_button("pull-exact")
                            .icon(gpui_kit::assets::IconName::Download)
                            .label(format!("Download {full}"))
                            .xsmall()
                            .primary()
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.local.models.update(cx, |m, cx| m.pull(&pull, cx));
                                this.local.tab = LocalTab::Installed;
                                cx.notify();
                            })),
                    )
            }))
            .children(note.map(|n| {
                h_flex()
                    .gap_2()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .when(searching, |d| d.child(Spinner::new().xsmall()))
                    .child(n)
            }))
            .child(
                h_flex()
                    .items_start()
                    .gap_2()
                    .child(column(left))
                    .child(column(right)),
            )
            .into_any_element()
    }

    fn render_library_card(
        &self,
        model: &LibraryModel,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let m = self.local.models.read(cx);
        let name = model.name.clone();
        // The tag picked, else the largest that fits, else the first.
        let picked = self
            .local
            .picked
            .get(&name)
            .cloned()
            .filter(|t| model.tags.iter().any(|x| &x.tag == t))
            .or_else(|| {
                model
                    .tags
                    .iter()
                    .rev()
                    .find(|t| m.size_of(&name, &t.tag).is_some_and(|s| m.fits(s)))
                    .map(|t| t.tag.clone())
            })
            .or_else(|| model.tags.first().map(|t| t.tag.clone()))
            .unwrap_or_else(|| "latest".into());
        let full = format!("{name}:{picked}");
        let installed = m.find(&full).is_some();
        let pull = m.pull_of(&full).cloned();
        let picked_size = m.size_of(&name, &picked);
        let too_big = picked_size.is_some_and(|s| !m.fits(s));
        let brand = crate::design::brand(cx);

        let tags: Vec<AnyElement> = model
            .tags
            .iter()
            .map(|t| {
                let size = m.size_of(&name, &t.tag);
                let have = m.find(&format!("{name}:{}", t.tag)).is_some();
                let fits = size.is_none_or(|s| m.fits(s));
                let label = match size {
                    Some(size) => format!("{} · {}", t.tag, human_bytes(size)),
                    None => t.tag.clone(),
                };
                let selected = t.tag == picked;
                let (fg, bg) = if have {
                    (theme.success, theme.success.opacity(0.12))
                } else if selected {
                    (brand.accent_text, brand.accent_soft)
                } else {
                    (
                        if fits {
                            theme.muted_foreground
                        } else {
                            theme.muted_foreground.opacity(0.6)
                        },
                        theme.muted,
                    )
                };
                let (card, tag) = (name.clone(), t.tag.clone());
                div()
                    .id(SharedString::from(format!("tag-{name}-{}", t.tag)))
                    .px_1p5()
                    .py_0p5()
                    .rounded(theme.radius)
                    .bg(bg)
                    .text_xs()
                    .text_color(fg)
                    .whitespace_nowrap()
                    .cursor_pointer()
                    .child(if have {
                        format!("{label} · installed")
                    } else {
                        label
                    })
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.local.picked.insert(card.clone(), tag.clone());
                        cx.notify();
                    }))
                    .into_any_element()
            })
            .collect();

        let footer: AnyElement = if let Some(pull) = pull {
            match pull.state {
                PullState::Failed(error) => {
                    let retry = full.clone();
                    h_flex()
                        .gap_2()
                        .child(
                            div()
                                .flex_1()
                                .text_xs()
                                .text_color(theme.danger)
                                .child(format!("Couldn't download: {error}")),
                        )
                        .child(
                            crate::design::compact_button(SharedString::from(format!(
                                "card-retry-{full}"
                            )))
                            .label("Retry")
                            .xsmall()
                            .secondary()
                            .on_click(cx.listener(
                                move |this, _, _, cx| {
                                    this.local.models.update(cx, |m, cx| m.pull(&retry, cx))
                                },
                            )),
                        )
                        .into_any_element()
                }
                _ => {
                    let cancel = full.clone();
                    h_flex()
                        .gap_2()
                        .child(
                            v_flex()
                                .flex_1()
                                .gap_1()
                                .child(
                                    div()
                                        .text_xs()
                                        .text_color(crate::design::progress(cx).text)
                                        .child(match pull.progress.fraction() {
                                            Some(f) => {
                                                format!("{picked} · downloading {:.0}%", f * 100.)
                                            }
                                            None => format!("{picked} · waiting to download"),
                                        }),
                                )
                                .child(
                                    Progress::new(SharedString::from(format!("card-pull-{full}")))
                                        .value(pull.progress.fraction().unwrap_or(0.) * 100.)
                                        .color(brand.accent),
                                ),
                        )
                        .child(
                            crate::design::compact_button(SharedString::from(format!(
                                "card-cancel-{full}"
                            )))
                            .label("Cancel")
                            .xsmall()
                            .secondary()
                            .on_click(cx.listener(
                                move |this, _, _, cx| {
                                    this.local.models.update(cx, |m, cx| m.cancel(&cancel, cx))
                                },
                            )),
                        )
                        .into_any_element()
                }
            }
        } else if installed {
            let model = full.clone();
            h_flex()
                .justify_end()
                .child(
                    crate::design::compact_button(SharedString::from(format!("use-{full}")))
                        .label("Use in an agent")
                        .xsmall()
                        .ghost()
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.new_agent_on(&model, window, cx)
                        })),
                )
                .into_any_element()
        } else {
            let pull = full.clone();
            h_flex()
                .gap_2()
                .justify_end()
                .when(too_big, |d| {
                    d.child(
                        div()
                            .flex_1()
                            .text_xs()
                            .text_color(theme.warning)
                            .child(format!(
                                "Needs more than this computer's {} of memory",
                                human_bytes(m.total_ram())
                            )),
                    )
                })
                .child(
                    crate::design::compact_button(SharedString::from(format!("download-{full}")))
                        .icon(gpui_kit::assets::IconName::Download)
                        .label(format!("Download {picked}"))
                        .xsmall()
                        .when(too_big, |b| b.secondary())
                        .when(!too_big, |b| b.primary())
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.local.models.update(cx, |m, cx| m.pull(&pull, cx))
                        })),
                )
                .into_any_element()
        };

        v_flex()
            .id(SharedString::from(format!("library-{name}")))
            .p_3()
            .gap_2()
            .rounded(theme.radius_lg)
            .border_1()
            .border_color(theme.border)
            .child(
                h_flex()
                    .gap_1()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_sm()
                            .font_medium()
                            .font_family(theme.mono_font_family.clone())
                            .child(name.clone()),
                    )
                    .children(capability_chips(&model.capabilities, theme)),
            )
            .when(!model.description.is_empty(), |d| {
                d.child(
                    div()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .line_clamp(2)
                        .child(model.description.clone()),
                )
            })
            .child(h_flex().gap_1().flex_wrap().children(tags))
            .child(footer)
            .into_any_element()
    }

    /// Opens Agents with a new Claude Code agent on Ollama's `model`.
    fn new_agent_on(&mut self, model: &str, window: &mut Window, cx: &mut Context<Self>) {
        let model = model.to_string();
        self.agents.update(cx, |agents, cx| {
            agents.new_agent_on(providers::OLLAMA_ID, &model, window, cx)
        });
        self.select(6, cx);
    }
}

/// The agents whose model is Ollama's `model`.
fn agents_using(model: &str, cx: &App) -> Vec<String> {
    let Some(hub) = crate::agents::try_hub(cx) else {
        return Vec::new();
    };
    hub.read(cx)
        .agents()
        .iter()
        .filter_map(|a| a.config.as_ref().ok())
        .filter(|c| c.provider == providers::OLLAMA_ID && c.model == model)
        .map(|c| c.name.clone())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[::core::prelude::v1::test]
    fn labels_context_and_time_left() {
        assert_eq!(context_label(40960), "40K");
        assert_eq!(context_label(131_072), "128K");
        assert_eq!(context_label(262_144), "256K");
        assert_eq!(context_label(1_048_576), "1M");
        assert_eq!(eta_label(std::time::Duration::from_secs(30)), "30 s left");
        assert_eq!(
            eta_label(std::time::Duration::from_secs(250)),
            "about 5 min left"
        );
        assert_eq!(
            eta_label(std::time::Duration::from_secs(3720)),
            "about 1 h 2 min left"
        );
    }
}
