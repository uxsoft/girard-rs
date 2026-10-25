//! Parsing `~/.aws/config` (and `~/.aws/credentials`) for the profiles the
//! settings form offers.
//!
//! The AWS SDK reads this file itself; Girard only needs the names and regions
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
    /// Whether the profile signs in through AWS SSO (`aws sso login`), as
    /// opposed to keys or a credential process the CLI can't refresh.
    pub sso: bool,
}

fn aws_file(env: &str, name: &str) -> Option<PathBuf> {
    if let Some(path) = std::env::var_os(env) {
        return Some(PathBuf::from(path));
    }
    dirs::home_dir().map(|h| h.join(".aws").join(name))
}

fn read(env: &str, name: &str) -> String {
    aws_file(env, name)
        .and_then(|p| std::fs::read_to_string(p).ok())
        .unwrap_or_default()
}

/// The profiles in `~/.aws/config`, in file order, then those only
/// `~/.aws/credentials` names (access keys). Empty when there are neither:
/// a profile can still be typed in by hand.
pub fn profiles() -> Vec<Profile> {
    merge(
        parse(&read("AWS_CONFIG_FILE", "config"), false),
        parse(&read("AWS_SHARED_CREDENTIALS_FILE", "credentials"), true),
    )
}

fn merge(mut config: Vec<Profile>, credentials: Vec<Profile>) -> Vec<Profile> {
    for profile in credentials {
        if !config.iter().any(|p| p.name == profile.name) {
            config.push(profile);
        }
    }
    config
}

/// `[profile x]` sections (and the bare `[default]` one) of the config file,
/// or every `[x]` section of the credentials file (`bare`). `[sso-session x]`
/// and other section types are skipped: they are not profiles to connect as.
fn parse(text: &str, bare: bool) -> Vec<Profile> {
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
                _ if bare => Some(section),
                Some(name) => Some(name.trim()),
                None if section == "default" => Some("default"),
                None => None,
            };
            current = name.map(|name| Profile {
                name: name.to_string(),
                region: None,
                sso_role: None,
                sso_account: None,
                sso: false,
            });
            continue;
        }
        let Some(profile) = &mut current else {
            continue;
        };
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
            "sso_session" | "sso_start_url" => profile.sso = true,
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
        let found = parse(CONFIG, false);
        assert_eq!(
            found.iter().map(|p| p.name.as_str()).collect::<Vec<_>>(),
            ["cline", "default"]
        );
        assert_eq!(found[0].region.as_deref(), Some("us-east-1"));
        assert_eq!(found[0].sso_role.as_deref(), Some("cline-pilot-role"));
        assert_eq!(found[0].sso_account.as_deref(), Some("042875827621"));
        assert_eq!(found[1].region.as_deref(), Some("eu-west-1"));
        assert!(found[0].sso);
        assert!(!found[1].sso);
        assert!(parse("", false).is_empty());
    }

    #[test]
    fn adds_profiles_only_the_credentials_file_names() {
        let credentials = parse(
            "[default]\naws_access_key_id = AKIA\n\n[keys-only]\naws_access_key_id = AKIB\n",
            true,
        );
        let merged = merge(parse(CONFIG, false), credentials);
        assert_eq!(
            merged.iter().map(|p| p.name.as_str()).collect::<Vec<_>>(),
            ["cline", "default", "keys-only"]
        );
        assert!(!merged[2].sso);
    }
}
