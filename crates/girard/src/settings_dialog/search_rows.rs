//! The Web Search group's settings: which provider searches go to, and the
//! API key of those that need one.

use crate::design::px;
use gpui_kit::component::input::{Input, InputState};
use web_search::Provider;

use super::*;
use crate::search_tool;

/// What the keychain holds for the provider's key.
#[derive(Clone, Copy, PartialEq)]
enum KeyStatus {
    Checking,
    Saved,
    Missing,
}

pub(super) struct SearchKeyForm {
    key: Entity<InputState>,
    status: KeyStatus,
    /// Set while saving or removing.
    busy: bool,
    error: Option<String>,
    /// The provider `status` is about.
    checked: Option<Provider>,
}

impl SearchKeyForm {
    pub(super) fn new(window: &mut Window, cx: &mut Context<SettingsDialog>) -> Self {
        let provider = search_tool::provider(cx);
        if provider.needs_key() {
            SettingsDialog::check_search_key(provider, cx);
        }
        Self {
            key: cx.new(|cx| {
                InputState::new(window, cx)
                    .placeholder("API key")
                    .masked(true)
            }),
            status: KeyStatus::Checking,
            busy: false,
            error: None,
            checked: Some(provider),
        }
    }
}

impl SettingsDialog {
    /// Reads whether `provider` has a key, off the UI thread. The caller
    /// sets `search.checked` to it.
    fn check_search_key(provider: Provider, cx: &mut Context<Self>) {
        let task = cx.background_spawn(async move { search_tool::load_key(provider) });
        cx.spawn(async move |this, cx| {
            let status = match task.await {
                Ok(Some(key)) if !key.trim().is_empty() => KeyStatus::Saved,
                Ok(_) => KeyStatus::Missing,
                Err(err) => {
                    tracing::warn!("reading the {} key: {err:#}", provider.name());
                    KeyStatus::Missing
                }
            };
            this.update(cx, |this, cx| {
                if this.search.checked == Some(provider) {
                    this.search.status = status;
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    /// Saves the typed key, or removes the saved one when `key` is `None`.
    fn change_search_key(
        &mut self,
        provider: Provider,
        key: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.search.busy {
            return;
        }
        self.search.busy = true;
        self.search.error = None;
        let saving = key.is_some();
        let task = cx.background_spawn(async move {
            match key {
                Some(key) => search_tool::save_key(provider, &key),
                None => search_tool::clear_key(provider),
            }
        });
        let input = self.search.key.clone();
        cx.spawn_in(window, async move |this, cx| {
            let result = task.await;
            this.update_in(cx, |this, window, cx| {
                this.search.busy = false;
                match result {
                    Ok(()) => {
                        this.search.status = if saving {
                            KeyStatus::Saved
                        } else {
                            KeyStatus::Missing
                        };
                        input.update(cx, |input, cx| input.set_value("", window, cx));
                    }
                    Err(err) => this.search.error = Some(format!("{err:#}")),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    pub(super) fn render_search_settings(
        &self,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let current = search_tool::provider(cx);
        let providers = h_flex()
            .gap_2()
            .children(Provider::ALL.into_iter().map(|provider| {
                let selected = provider == current;
                crate::design::button(provider.id())
                    .label(provider.name())
                    .small()
                    .secondary()
                    .toggled(selected)
                    .when(selected, |b| b.primary())
                    .on_click(cx.listener(move |this, _, window, cx| {
                        search_tool::set_provider(provider, window, cx);
                        if provider.needs_key() && this.search.checked != Some(provider) {
                            this.search.checked = Some(provider);
                            this.search.status = KeyStatus::Checking;
                            this.search.error = None;
                            Self::check_search_key(provider, cx);
                        }
                        cx.notify();
                    }))
            }));
        let key = current.needs_key().then(|| {
            let status = match self.search.status {
                KeyStatus::Checking => "Checking…",
                KeyStatus::Saved => "Key saved",
                KeyStatus::Missing => "No key: searches fail until you add one",
            };
            let saved = self.search.status == KeyStatus::Saved;
            v_flex()
                .gap_1()
                .child(
                    h_flex()
                        .gap_2()
                        .child(
                            div().flex_1().min_w_0().child(
                                Input::new(&self.search.key)
                                    .small()
                                    .h(px(crate::design::CONTROL)),
                            ),
                        )
                        .child(
                            crate::design::button("search-key-save")
                                .label("Save")
                                .small()
                                .primary()
                                .disabled(self.search.busy)
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    let key = this.search.key.read(cx).value().trim().to_string();
                                    if !key.is_empty() {
                                        this.change_search_key(current, Some(key), window, cx);
                                    }
                                })),
                        )
                        .when(saved, |row| {
                            row.child(
                                crate::design::button("search-key-remove")
                                    .label("Remove")
                                    .small()
                                    .secondary()
                                    .disabled(self.search.busy)
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        this.change_search_key(current, None, window, cx);
                                    })),
                            )
                        }),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(match &self.search.error {
                            Some(_) => theme.danger,
                            None => theme.muted_foreground,
                        })
                        .child(match &self.search.error {
                            Some(err) => SharedString::from(err.clone()),
                            None => format!(
                                "{status}. Get a key at serper.dev; Girard keeps it in the system \
keychain."
                            )
                            .into(),
                        }),
                )
        });
        v_flex()
            .gap_2()
            .child(
                div()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child("Search with"),
            )
            .child(providers)
            .children(key)
            .into_any_element()
    }
}
