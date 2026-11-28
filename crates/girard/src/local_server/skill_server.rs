//! Girard's global skills over MCP (`io.modelcontextprotocol/skills`), for
//! harnesses that read skills from their MCP servers: `skills/list`,
//! `skills/get`, and each skill's files through `resources/read` at
//! `skill://<name>/<path>`. A session sees only the skills its scope names.

use base64::Engine as _;
use serde_json::{Value, json};
use sha2::{Digest as _, Sha256};

use crate::skills::{self, Skill};

const SCHEME: &str = "skill://";
const SKILL_FILE: &str = "SKILL.md";
/// Most files a skill may have to be offered, SKILL.md included.
const MAX_FILES: usize = 512;
/// Most bytes a skill's files may add up to.
const MAX_BYTES: u64 = 16 * 1024 * 1024;

/// The skills `names` allows that exist and are on.
fn allowed(names: &[String]) -> impl Iterator<Item = Skill> + '_ {
    names
        .iter()
        .filter_map(|name| skills::get(name))
        .filter(|skill| skill.enabled)
}

/// `skills/list`: every skill `names` allows, within the size limits.
pub fn list(names: &[String]) -> Value {
    let skills: Vec<Value> = allowed(names).filter_map(|s| entry(&s)).collect();
    crate::mcp_protocol::uncached(json!({ "skills": skills }))
}

/// `skills/get`: the skill whose SKILL.md is at `uri`.
pub fn get(names: &[String], uri: &str) -> Result<Value, String> {
    let (name, path) = split(uri)?;
    if path != SKILL_FILE {
        return Err(format!("Not a skill: {uri}"));
    }
    allowed(names)
        .find(|s| s.name == name)
        .and_then(|s| entry(&s))
        .map(|skill| json!({ "skill": skill }))
        .ok_or_else(|| format!("Unknown skill: {uri}"))
}

/// `resources/read`: one file of a skill `names` allows.
pub fn read(names: &[String], uri: &str) -> Result<Value, String> {
    let unknown = || format!("Unknown resource: {uri}");
    let (name, path) = split(uri)?;
    let skill = allowed(names)
        .find(|s| s.name == name)
        .ok_or_else(unknown)?;
    if path != SKILL_FILE && !skill.files.iter().any(|f| f == path) {
        return Err(unknown());
    }
    let folder = skill.path.parent().ok_or_else(unknown)?;
    let file = skills::safe_file(folder, path).map_err(|_| unknown())?;
    let bytes = std::fs::read(&file).map_err(|_| unknown())?;
    let content = match String::from_utf8(bytes) {
        Ok(text) => json!({ "uri": uri, "mimeType": mime(path), "text": text }),
        Err(e) => json!({
            "uri": uri,
            "mimeType": "application/octet-stream",
            "blob": base64::engine::general_purpose::STANDARD.encode(e.into_bytes()),
        }),
    };
    Ok(json!({ "contents": [content] }))
}

/// A skill's `skills/list` entry; `None` when it is too large to offer or a
/// file can't be read.
fn entry(skill: &Skill) -> Option<Value> {
    let folder = skill.path.parent()?;
    let paths = std::iter::once(SKILL_FILE).chain(skill.files.iter().map(String::as_str));
    if skill.files.len() + 1 > MAX_FILES {
        tracing::warn!("Skill {} has too many files to offer over MCP", skill.name);
        return None;
    }
    let mut total = 0u64;
    let mut resources = Vec::new();
    for path in paths {
        let bytes = std::fs::read(folder.join(path)).ok()?;
        total += bytes.len() as u64;
        if total > MAX_BYTES {
            tracing::warn!("Skill {} is too large to offer over MCP", skill.name);
            return None;
        }
        resources.push(json!({
            "uri": format!("{SCHEME}{}/{path}", skill.name),
            "digest": format!("sha256:{:x}", Sha256::digest(&bytes)),
            "size": bytes.len(),
        }));
    }
    Some(json!({
        "uri": format!("{SCHEME}{}/{SKILL_FILE}", skill.name),
        "frontmatter": { "name": skill.name, "description": skill.description },
        "resources": resources,
    }))
}

/// The skill name and file path of `skill://<name>/<path>`.
fn split(uri: &str) -> Result<(&str, &str), String> {
    uri.strip_prefix(SCHEME)
        .and_then(|rest| rest.split_once('/'))
        .filter(|(name, path)| !name.is_empty() && !path.is_empty())
        .ok_or_else(|| format!("Not a skill resource: {uri}"))
}

fn mime(path: &str) -> &'static str {
    if path.ends_with(".md") {
        "text/markdown"
    } else {
        "text/plain"
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn uris_split_into_name_and_path() {
        assert_eq!(split("skill://a/SKILL.md"), Ok(("a", "SKILL.md")));
        assert_eq!(split("skill://a/docs/x.md"), Ok(("a", "docs/x.md")));
        assert!(split("file:///etc/passwd").is_err());
        assert!(split("skill://a").is_err());
        assert!(split("skill:///SKILL.md").is_err());
    }

    #[::core::prelude::v1::test]
    fn serves_only_allowed_skills_and_their_files() {
        let tmp = tempfile::tempdir().unwrap();
        let _dir = crate::store::TestDataDir::new(tmp.path().into());
        skills::save("alpha", "First", "Do A").unwrap();
        skills::save("beta", "Second", "Do B").unwrap();
        skills::save("off", "Off", "Do C").unwrap();
        skills::set_enabled("off", false).unwrap();
        std::fs::create_dir_all(skills::dir().join("alpha/docs")).unwrap();
        std::fs::write(skills::dir().join("alpha/docs/notes.md"), "notes").unwrap();
        std::fs::write(tmp.path().join("secret.txt"), "no").unwrap();
        let names: Vec<String> = ["alpha", "off", "missing"].map(String::from).into();

        let listed = list(&names);
        let skills = listed["skills"].as_array().unwrap();
        assert_eq!(skills.len(), 1, "only alpha is allowed and on: {listed}");
        assert_eq!(listed["cacheScope"], "private");
        let alpha = &skills[0];
        assert_eq!(alpha["uri"], "skill://alpha/SKILL.md");
        assert_eq!(alpha["frontmatter"]["description"], "First");
        let resources = alpha["resources"].as_array().unwrap();
        let notes = resources
            .iter()
            .find(|r| r["uri"] == "skill://alpha/docs/notes.md")
            .unwrap();
        assert_eq!(notes["size"], 5);
        assert_eq!(
            notes["digest"],
            format!("sha256:{:x}", Sha256::digest(b"notes"))
        );

        assert_eq!(
            get(&names, "skill://alpha/SKILL.md").unwrap()["skill"]["uri"],
            "skill://alpha/SKILL.md"
        );
        assert!(
            get(&names, "skill://beta/SKILL.md").is_err(),
            "beta isn't allowed"
        );
        assert!(get(&names, "skill://off/SKILL.md").is_err(), "off is off");

        let read_notes = read(&names, "skill://alpha/docs/notes.md").unwrap();
        assert_eq!(read_notes["contents"][0]["text"], "notes");
        assert_eq!(read_notes["contents"][0]["mimeType"], "text/markdown");
        let skill_md = read(&names, "skill://alpha/SKILL.md").unwrap();
        assert!(
            skill_md["contents"][0]["text"]
                .as_str()
                .unwrap()
                .contains("Do A")
        );
        for escape in [
            "skill://alpha/../../secret.txt",
            "skill://alpha/../beta/SKILL.md",
            "skill://beta/SKILL.md",
        ] {
            assert!(read(&names, escape).is_err(), "{escape}");
        }
    }
}
