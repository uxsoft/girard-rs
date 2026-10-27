//! Signing in to an AWS profile, by running the AWS CLI's SSO login.
//!
//! The SDK can read and refresh the token the CLI caches, but it cannot
//! obtain one: that is an interactive browser flow. So sign-in shells out to
//! `aws sso login`, the same command the corporate setup guide documents,
//! and reports the verification URL it prints.

use std::process::Stdio;

use anyhow::{Context as _, Result, bail};

/// Where the AWS CLI is, or how to install it.
pub fn cli() -> Result<std::path::PathBuf> {
    agent_core::find_tool("aws", "GIRARD_AWS_PATH").context(
        "The AWS CLI (`aws`) was not found. Install it (`brew install awscli`), or set GIRARD_AWS_PATH.",
    )
}

fn command(profile: &str, args: &[&str]) -> Result<tokio::process::Command> {
    let mut cmd = tokio::process::Command::new(cli()?);
    cmd.args(args)
        .args(["--profile", profile])
        .stdin(Stdio::null())
        .kill_on_drop(true);
    Ok(cmd)
}

/// Runs `aws sso login`, calling `on_url` with the verification URL it prints
/// (the CLI opens the browser itself).
pub async fn login(profile: &str, on_url: impl Fn(String) + Send) -> Result<()> {
    let child = command(profile, &["sso", "login"])?
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .context("Could not run `aws sso login`")?;
    agent_core::cli_login::run(child, "AWS", "`aws sso login` failed", on_url).await
}

/// Runs `aws sso logout`. Despite `--profile`, the CLI clears every cached
/// SSO token, and the credentials obtained with them, for all profiles on
/// the machine — there is no way to sign out of just one.
pub async fn logout(profile: &str) -> Result<()> {
    let out = command(profile, &["sso", "logout"])?.output().await?;
    if !out.status.success() {
        bail!(
            "`aws sso logout` failed: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        );
    }
    Ok(())
}
