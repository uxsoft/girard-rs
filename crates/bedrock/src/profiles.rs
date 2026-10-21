//! Parsing `~/.aws/config` for the profiles the settings form offers.
//!
//! The AWS SDK reads this file itself; Wisp only needs the names and regions
//! to fill the form in, so this is a deliberately small ini reader rather
//! than a dependency.

use std::path::PathBuf;

/// A profile in `~/.aws/config`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Profile {
    pub name: String,
    /// The profile's `region`, when it sets one.
    pub region: Option<String>,
    /// The SSO role the profile assumes, shown as a hint in the UI.
    pub sso_role: Option<String>,
    /// The AWS account the SSO role belongs to.
    pub sso_account: Option<String>,
}

fn config_path() -> Option<PathBuf> {
    if let Some(path) = std::env::var_os("AWS_CONFIG_FILE") {
        return Some(PathBuf::from(path));
    }
    dirs::home_dir().map(|h| h.join(".aws/config"))
}

/// The profiles in `~/.aws/config`, in file order. Empty when there is no
/// config file: a profile can still be typed in by hand.
pub fn profiles() -> Vec<Profile> {
    config_path()
        .and_then(|p| std::fs::read_to_string(p).ok())
        .map(|text| parse(&text))
        .unwrap_or_default()
}

/// `[profile x]` sections (and the bare `[default]` one). `[sso-session x]`
/// and other section types are skipped: they are not profiles to connect as.
fn parse(text: &str) -> Vec<Profile> {
    let mut out: Vec<Profile> = Vec::new();
    let mut current: Option<Profile> = None;
    for line in text.lines() {
        let line = line.trim();
        if line.starts_with('#') || line.starts_with(';') {
            continue;
        }
        if let Some(section) = line.strip_prefix('[').and_then(|l| l.strip_suffix(']')) {
            out.extend(current.take());
            let section = section.trim();
            let name = match section.strip_prefix("profile ") {
                Some(name) => Some(name.trim()),
                None if section == "default" => Some("default"),
                None => None,
            };
            current = name.map(|name| Profile {
                name: name.to_string(),
                region: None,
                sso_role: None,
                sso_account: None,
            });
            continue;
        }
        let Some(profile) = &mut current else { continue };
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        let value = value.trim().to_string();
        if value.is_empty() {
            continue;
        }
        match key.trim() {
            "region" => profile.region = Some(value),
            "sso_role_name" => profile.sso_role = Some(value),
            "sso_account_id" => profile.sso_account = Some(value),
            _ => {}
        }
    }
    out.extend(current);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const CONFIG: &str = r#"
[profile cline]
sso_session = cline
sso_account_id = 042875827621
sso_role_name = cline-pilot-role
region = us-east-1

# a comment
[sso-session cline]
sso_start_url = https://example.awsapps.com/start/
sso_region = us-east-1

[default]
region = eu-west-1
"#;

    #[test]
    fn reads_profiles_and_skips_other_sections() {
        let found = parse(CONFIG);
        assert_eq!(
            found.iter().map(|p| p.name.as_str()).collect::<Vec<_>>(),
            ["cline", "default"]
        );
        assert_eq!(found[0].region.as_deref(), Some("us-east-1"));
        assert_eq!(found[0].sso_role.as_deref(), Some("cline-pilot-role"));
        assert_eq!(found[0].sso_account.as_deref(), Some("042875827621"));
        assert_eq!(found[1].region.as_deref(), Some("eu-west-1"));
        assert!(parse("").is_empty());
    }
}
