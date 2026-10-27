//! A project's GitHub repository, called through `gh api` as the account
//! the clone is pinned to. Blocking: call from the background executor,
//! never the tokio runtime.
use super::*;
use crate::github::{self, ApiAuth};
use serde_json::Value;

pub struct Repo {
    auth: ApiAuth,
    pub(super) path: String,
}

impl Repo {
    pub fn open(project: &ProjectRecord) -> Result<Self> {
        let (auth, path) =
            crate::runtime::rt().block_on(github::repo_auth(&project.path, &project.remote))?;
        Ok(Self { auth, path })
    }

    /// `owner/repo`.
    pub fn path(&self) -> &str {
        &self.path
    }

    pub(super) fn call(
        &self,
        method: &str,
        path: &str,
        fields: &[(&str, String)],
    ) -> Result<Value> {
        self.call_typed(method, path, fields, &[])
    }

    /// [`Self::call`] with `typed` fields, which keep their JSON type.
    pub(super) fn call_typed(
        &self,
        method: &str,
        path: &str,
        fields: &[(&str, String)],
        typed: &[(&str, String)],
    ) -> Result<Value> {
        let out = crate::runtime::rt()
            .block_on(github::api_typed(&self.auth, method, path, fields, typed))?;
        Ok(serde_json::from_slice(&out)?)
    }

    /// Every page of the list at `path`.
    pub(super) fn pages<T: serde::de::DeserializeOwned>(&self, path: &str) -> Result<Vec<T>> {
        let pages = crate::runtime::rt().block_on(github::api_pages(&self.auth, path))?;
        Ok(serde_json::from_slice(&pages)?)
    }
}

/// Whether `error` is GitHub answering with one of `codes`.
pub(super) fn answered(error: &anyhow::Error, codes: &[u16]) -> bool {
    github::status(error).is_some_and(|status| codes.contains(&status))
}
