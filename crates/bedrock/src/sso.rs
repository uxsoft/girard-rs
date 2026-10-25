//! Signing in to an AWS profile, by running the AWS CLI's SSO login.
//!
//! The SDK can read and refresh the token the CLI caches, but it cannot
//! obtain one: that is an interactive browser flow. So sign-in shells out to
//! `aws sso login`, the same command the corporate setup guide documents,
//! and reports the verification URL it prints.

use std::{process::Stdio, time::Duration};

use anyhow::{Context as _, Result, bail};
use tokio::io::{AsyncBufReadExt, BufReader};

/// How long the user has to finish signing in in the browser.
const LOGIN_TIMEOUT: Duration = Duration::from_secs(600);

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
    let mut child = command(profile, &["sso", "login"])?
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .context("Could not run `aws sso login`")?;
    let mut lines = futures::stream::select(
        stream_lines(child.stdout.take()),
        stream_lines(child.stderr.take()),
    );
    let mut output = String::new();
    let mut prompted = false;
    let read = async {
        use futures::StreamExt as _;
        while let Some(line) = lines.next().await {
            if !prompted && let Some(url) = find_url(&line) {
                prompted = true;
                on_url(url);
            }
            output.push_str(&line);
            output.push('\n');
        }
    };
    tokio::time::timeout(LOGIN_TIMEOUT, read)
        .await
        .context("AWS sign-in timed out")?;
    let status = child.wait().await?;
    if !status.success() {
        bail!("`aws sso login` failed: {}", output.trim());
    }
    Ok(())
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

fn stream_lines(
    r: Option<impl tokio::io::AsyncRead + Unpin + Send + 'static>,
) -> futures::stream::BoxStream<'static, String> {
    use futures::StreamExt as _;
    match r {
        Some(r) => futures::stream::unfold(BufReader::new(r).lines(), |mut lines| async move {
            lines.next_line().await.ok().flatten().map(|l| (l, lines))
        })
        .boxed(),
        None => futures::stream::empty().boxed(),
    }
}

/// The first URL in a line of CLI output.
fn find_url(line: &str) -> Option<String> {
    let start = line.find("https://")?;
    Some(
        line[start..]
            .chars()
            .take_while(|c| !c.is_whitespace())
            .collect(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_the_verification_url() {
        assert_eq!(
            find_url("https://device.sso.us-east-1.amazonaws.com/ (then enter ABCD-1234)")
                .as_deref(),
            Some("https://device.sso.us-east-1.amazonaws.com/")
        );
        assert_eq!(find_url("Attempting to open the page"), None);
    }
}
