//! What Settings › Microsoft 365 shows and changes: the user's Entra app
//! (`graph.json`), the areas agents may use, and the sign-in, whose tokens
//! stay in the keychain and in [`client`]. Also who is signed in and which
//! permissions they granted, read back from Graph.

use std::collections::BTreeSet;
use std::path::PathBuf;

use anyhow::{Context as _, Result};
use gpui_kit::*;
use serde_json::Value;

use super::{Area, GraphConfig, api, auth, client, setup};
use crate::{mcp_oauth, runtime, store};

pub const FILE: &str = "graph.json";

/// What agents get of an area with the permissions the app is approved
/// for, and the ones to ask an admin for otherwise.
#[derive(Clone, Debug, PartialEq)]
pub enum Access {
    /// Every tool works, or it can't be told.
    Full,
    /// Some tools work.
    Limited(Vec<&'static str>),
    /// No tool works.
    None(Vec<&'static str>),
}

/// Who is signed in, from Graph's `/me`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Account {
    pub name: String,
    pub email: String,
}

pub struct GraphHub {
    path: PathBuf,
    config: GraphConfig,
    /// Why `graph.json` couldn't be read; it is then never saved over.
    load_error: Option<String>,
    /// Whether the startup keychain read has finished.
    loaded: bool,
    account: Option<Account>,
    /// The permissions the token carries; `None` when it can't be read.
    granted: Option<BTreeSet<String>>,
    /// Signing in now.
    signing_in: bool,
    /// Why the last sign-in or check failed.
    error: Option<String>,
    _sign_in: Option<Task<()>>,
    /// Signed in as far as previews are concerned.
    #[cfg(test)]
    preview_signed_in: bool,
}

pub fn hub(cx: &mut App) -> Entity<GraphHub> {
    crate::hub::get_or_init(cx, |cx| cx.new(GraphHub::new))
}

impl GraphHub {
    pub fn new(cx: &mut Context<Self>) -> Self {
        let path = store::data_dir().join(FILE);
        let (mut config, load_error) = match store::load_json::<GraphConfig>(&path) {
            Ok(config) => (config.unwrap_or_default(), None),
            Err(error) => (GraphConfig::default(), Some(error)),
        };
        if config.areas.is_empty() && !config.complete() {
            config.areas = super::default_areas();
        }
        if config.complete() {
            client::set(Some(config.clone()), None);
            cx.spawn(async move |this, cx| {
                let grant = cx
                    .background_executor()
                    .spawn(async { mcp_oauth::load_grant(&client::keychain_service()) })
                    .await;
                this.update(cx, |this, cx| {
                    match grant {
                        Ok(grant) => {
                            this.granted = grant
                                .as_ref()
                                .and_then(|g| auth::granted_scopes(&g.access_token));
                            client::set(Some(this.config.clone()), grant);
                            if client::signed_in() {
                                this.verify(cx);
                            }
                        }
                        Err(err) => this.error = Some(format!("{err:#}")),
                    }
                    this.loaded = true;
                    cx.notify();
                })
                .ok();
            })
            .detach();
        }
        // A refresh, or a sign-in Graph turned down, changes what shows.
        let mut changes = client::subscribe();
        cx.spawn(async move |this, cx| {
            while changes.changed().await.is_ok() {
                let alive = this.update(cx, |this, cx| {
                    if !client::signed_in() {
                        this.account = None;
                        this.granted = None;
                    }
                    cx.notify();
                });
                if alive.is_err() {
                    break;
                }
            }
        })
        .detach();
        let loaded = !config.complete();
        Self {
            path,
            config,
            load_error,
            loaded,
            account: None,
            granted: None,
            signing_in: false,
            error: None,
            _sign_in: None,
            #[cfg(test)]
            preview_signed_in: false,
        }
    }

    pub fn config(&self) -> &GraphConfig {
        &self.config
    }

    pub fn load_error(&self) -> Option<&str> {
        self.load_error.as_deref()
    }

    pub fn signed_in(&self) -> bool {
        #[cfg(test)]
        if self.preview_signed_in {
            return true;
        }
        client::signed_in()
    }

    pub fn signing_in(&self) -> bool {
        self.signing_in
    }

    pub fn account(&self) -> Option<&Account> {
        self.account.as_ref()
    }

    pub fn error(&self) -> Option<&str> {
        self.error.as_deref()
    }

    /// The permissions to ask an admin for so that every tool of the
    /// turned-on areas works; empty when they can't be told.
    pub fn missing_scopes(&self) -> Vec<&'static str> {
        match &self.granted {
            Some(granted) if self.signed_in() => {
                api::missing_for(&self.config.areas, Some(granted))
            }
            _ => Vec::new(),
        }
    }

    /// What agents get of `area` with the app's approved permissions.
    pub fn access(&self, area: Area) -> Access {
        if !self.signed_in() {
            return Access::Full;
        }
        let (usable, unusable) = api::area_tools(area, self.granted.as_ref());
        let mut missing: Vec<&'static str> = Vec::new();
        for spec in &unusable {
            let need = api::ask_for(spec);
            if !missing.contains(&need) {
                missing.push(need);
            }
        }
        match (usable.is_empty(), unusable.is_empty()) {
            (_, true) => Access::Full,
            (true, false) => Access::None(missing),
            (false, false) => Access::Limited(missing),
        }
    }

    /// Whether an admin has to approve something: Entra asked for one at
    /// sign-in, or the app isn't approved for what turned-on areas need.
    /// Girard asks only for what the app is approved for, so an admin
    /// approves the rest.
    pub fn needs_admin(&self) -> bool {
        self.error.as_deref().is_some_and(auth::needs_consent) || !self.missing_scopes().is_empty()
    }

    fn write(&self) -> Result<()> {
        if let Some(error) = &self.load_error {
            anyhow::bail!("{error}");
        }
        store::write_json(&self.path, &self.config)
            .with_context(|| format!("saving {}", self.path.display()))
    }

    /// Saves the app to sign in with. A different app forgets the sign-in.
    pub fn set_app(&mut self, tenant: &str, client_id: &str, cx: &mut Context<Self>) -> Result<()> {
        let (tenant, client_id) = (tenant.trim().to_string(), client_id.trim().to_string());
        if let Some(problem) = setup::tenant_problem(&tenant) {
            anyhow::bail!(problem);
        }
        anyhow::ensure!(
            setup::is_guid(&client_id),
            "The Application (client) ID is a GUID, from the app's Overview page."
        );
        let changed = tenant != self.config.tenant || client_id != self.config.client_id;
        self.config.tenant = tenant;
        self.config.client_id = client_id;
        if self.config.areas.is_empty() {
            self.config.areas = super::default_areas();
        }
        self.write()?;
        if changed {
            self.forget_sign_in(cx);
        }
        client::set(Some(self.config.clone()), None);
        cx.notify();
        Ok(())
    }

    /// Turns area `area` on or off. Turning one on that needs permissions
    /// the sign-in lacks asks the user to sign in again, in Settings.
    pub fn set_area(&mut self, area: Area, on: bool, cx: &mut Context<Self>) -> Result<()> {
        if on {
            self.config.areas.insert(area);
        } else {
            self.config.areas.remove(&area);
        }
        self.write()?;
        self.sync_client();
        cx.notify();
        Ok(())
    }

    /// Hands the tools the current app and areas, keeping the sign-in.
    fn sync_client(&self) {
        client::set_areas(self.config.areas.clone());
    }

    /// Signs in in the system browser, asking for what the turned-on
    /// areas need.
    pub fn sign_in(&mut self, cx: &mut Context<Self>) {
        if self.signing_in || !self.config.complete() {
            return;
        }
        self.signing_in = true;
        self.error = None;
        cx.notify();
        let config = self.config.clone();
        self._sign_in = Some(cx.spawn(async move |this, cx| {
            let started = config.clone();
            let signed = runtime::on_tokio_cancellable(async move {
                auth::sign_in(&config, |page| crate::launch::open_url(page)).await
            })
            .await;
            this.update(cx, |this, cx| {
                // The user may have changed the app, reset or signed out
                // while the browser was open; that sign-in is then stale.
                let same_app = this.config.tenant == started.tenant
                    && this.config.client_id == started.client_id;
                if !this.signing_in || !same_app {
                    return;
                }
                this.signing_in = false;
                match signed {
                    Ok(grant) => {
                        this.granted = auth::granted_scopes(&grant.access_token);
                        client::set(Some(this.config.clone()), Some(grant.clone()));
                        cx.background_executor()
                            .spawn(async move {
                                if let Err(err) =
                                    mcp_oauth::save_grant(&client::keychain_service(), &grant)
                                {
                                    tracing::warn!(
                                        "couldn't keep the Microsoft 365 sign-in: {err:#}"
                                    );
                                }
                            })
                            .detach();
                        this.verify(cx);
                    }
                    Err(err) => {
                        tracing::warn!("Microsoft 365 sign-in failed: {err:#}");
                        this.error = Some(format!("{err:#}"));
                    }
                }
                cx.notify();
            })
            .ok();
        }));
    }

    /// Stops waiting for a sign-in the user abandoned.
    pub fn cancel_sign_in(&mut self, cx: &mut Context<Self>) {
        self._sign_in = None;
        self.signing_in = false;
        cx.notify();
    }

    /// Reads who is signed in from Graph, which also proves the sign-in
    /// works.
    pub fn verify(&mut self, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            let me = runtime::on_tokio(async {
                client::json(
                    client::Request::get("me")
                        .query("$select", "displayName,mail,userPrincipalName"),
                )
                .await
                .map_err(anyhow::Error::msg)
            })
            .await;
            this.update(cx, |this, cx| {
                match me {
                    Ok(me) => {
                        this.account = Some(account(&me));
                        this.granted = client::granted_scopes().or(this.granted.take());
                        this.error = None;
                    }
                    Err(err) => {
                        tracing::warn!("Microsoft 365 check failed: {err:#}");
                        this.error = Some(format!("{err:#}"));
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Forgets the sign-in; the app stays set up.
    pub fn sign_out(&mut self, cx: &mut Context<Self>) {
        self.forget_sign_in(cx);
        client::set(self.config.complete().then(|| self.config.clone()), None);
        cx.notify();
    }

    fn forget_sign_in(&mut self, cx: &mut Context<Self>) {
        // A sign-in still open in the browser is for what is forgotten.
        self._sign_in = None;
        self.signing_in = false;
        self.account = None;
        self.granted = None;
        self.error = None;
        cx.background_executor()
            .spawn(async {
                if let Err(err) = mcp_oauth::clear_grant(&client::keychain_service()) {
                    tracing::warn!("{err:#}");
                }
            })
            .detach();
    }

    /// Forgets the app and the sign-in, back to the first step.
    pub fn reset(&mut self, cx: &mut Context<Self>) -> Result<()> {
        self.forget_sign_in(cx);
        self.config = GraphConfig {
            areas: self.config.areas.clone(),
            ..GraphConfig::default()
        };
        self.write()?;
        client::set(None, None);
        cx.notify();
        Ok(())
    }

    #[cfg(test)]
    pub(crate) fn preview(
        &mut self,
        config: GraphConfig,
        account: Option<Account>,
        granted: Option<BTreeSet<String>>,
        error: Option<String>,
    ) {
        // Leaves the tools' shared connection alone, which other tests read.
        self.preview_signed_in = account.is_some();
        self.config = config;
        self.account = account;
        self.granted = granted;
        self.error = error;
        self.loaded = true;
    }
}

fn account(me: &Value) -> Account {
    let field = |name: &str| me[name].as_str().unwrap_or("").to_string();
    let email = Some(field("mail"))
        .filter(|m| !m.is_empty())
        .unwrap_or_else(|| field("userPrincipalName"));
    Account {
        name: field("displayName"),
        email,
    }
}
