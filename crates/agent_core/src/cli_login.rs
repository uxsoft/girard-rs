//! Signing in through a CLI's own login command (`claude auth login`,
//! `aws sso login`): it prints a URL, opens the browser itself, and exits
//! once the user has finished there.

use std::time::Duration;

use anyhow::{Context as _, Result, bail};
use futures::{StreamExt as _, stream::BoxStream};
use tokio::io::{AsyncBufReadExt as _, BufReader};

/// How long the user has to finish signing in in the browser.
const TIMEOUT: Duration = Duration::from_secs(600);

/// Waits for `child`, spawned with piped stdout and stderr, to exit, calling
/// `on_url` with the first URL it prints. `what` names the sign-in for the
/// timeout error ("Claude sign-in timed out"); `failed` starts the error
/// when it fails, followed by everything it printed.
pub async fn run(
    mut child: tokio::process::Child,
    what: &str,
    failed: &str,
    on_url: impl Fn(String) + Send,
) -> Result<()> {
    let mut lines = futures::stream::select(
        stream_lines(child.stdout.take()),
        stream_lines(child.stderr.take()),
    );
    let mut output = String::new();
    let mut prompted = false;
    let read = async {
        while let Some(line) = lines.next().await {
            if !prompted && let Some(url) = find_url(&line) {
                prompted = true;
                on_url(url);
            }
            output.push_str(&line);
            output.push('\n');
        }
    };
    tokio::time::timeout(TIMEOUT, read)
        .await
        .with_context(|| format!("{what} sign-in timed out"))?;
    let status = child.wait().await?;
    if !status.success() {
        bail!("{failed}: {}", output.trim());
    }
    Ok(())
}

fn stream_lines(
    r: Option<impl tokio::io::AsyncRead + Unpin + Send + 'static>,
) -> BoxStream<'static, String> {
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
        assert_eq!(
            find_url("Visit https://claude.ai/oauth?x=1 to continue").as_deref(),
            Some("https://claude.ai/oauth?x=1")
        );
        assert_eq!(find_url("Attempting to open the page"), None);
    }
}
