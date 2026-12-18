//! Girard's global skills over MCP (`io.modelcontextprotocol/skills`), for
//! harnesses that read skills from their MCP servers: `skills/list`,
//! `skills/get`, and each skill's files through `resources/read` at
//! `skill://<name>/<path>`. A session sees only the skills its scope names.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::SystemTime;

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
    let file = file_of(folder, path).ok_or_else(unknown)?;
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

/// File `path` of the skill in `folder`, the way [`read`] serves it: a
/// regular file inside the folder, reached through no symlink.
fn file_of(folder: &Path, path: &str) -> Option<PathBuf> {
    let file = skills::safe_file(folder, path).ok()?;
    std::fs::symlink_metadata(&file)
        .is_ok_and(|m| m.is_file())
        .then_some(file)
}

/// The size and SHA-256 of `file`, hashed again only when its size or
/// modification time changed since the last time.
fn digest(file: &Path) -> Option<(u64, String)> {
    type Seen = HashMap<PathBuf, (u64, SystemTime, String)>;
    static DIGESTS: OnceLock<Mutex<Seen>> = OnceLock::new();
    let meta = std::fs::symlink_metadata(file).ok()?;
    let (size, modified) = (meta.len(), meta.modified().ok()?);
    let digests = DIGESTS.get_or_init(Mutex::default);
    if let Some((s, m, digest)) = digests.lock().unwrap_or_else(|e| e.into_inner()).get(file)
        && (*s, *m) == (size, modified)
    {
        return Some((size, digest.clone()));
    }
    let bytes = std::fs::read(file).ok()?;
    let digest = sha256_digest(&bytes);
    let size = bytes.len() as u64;
    digests
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(file.to_path_buf(), (size, modified, digest.clone()));
    Some((size, digest))
}

/// `bytes`' SHA-256, as `sha256:` and lowercase hex.
fn sha256_digest(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    Sha256::digest(bytes)
        .iter()
        .fold(String::from("sha256:"), |mut out, byte| {
            let _ = write!(out, "{byte:02x}");
            out
        })
}

/// A skill's `skills/list` entry; `None` when it is too large to offer or a
/// file can't be served.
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
        // Only what `read` serves is listed: a symlink is neither.
        let Some(file) = file_of(folder, path) else {
            if path == SKILL_FILE {
                return None;
            }
            continue;
        };
        let (size, digest) = digest(&file)?;
        total += size;
        if total > MAX_BYTES {
            tracing::warn!("Skill {} is too large to offer over MCP", skill.name);
            return None;
        }
        resources.push(json!({
            "uri": format!("{SCHEME}{}/{path}", skill.name),
            "digest": digest,
            "size": size,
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
            super::sha256_digest(b"notes")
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
        // A file changed since it was hashed gets its new digest.
        std::fs::write(skills::dir().join("alpha/docs/notes.md"), "notes, longer").unwrap();
        let relisted = list(&names);
        let notes = relisted["skills"][0]["resources"]
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["uri"] == "skill://alpha/docs/notes.md")
            .unwrap()
            .clone();
        assert_eq!(notes["size"], 13);
        for escape in [
            "skill://alpha/../../secret.txt",
            "skill://alpha/../beta/SKILL.md",
            "skill://beta/SKILL.md",
        ] {
            assert!(read(&names, escape).is_err(), "{escape}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_symlinked_file_is_neither_listed_nor_served() {
        let tmp = tempfile::tempdir().unwrap();
        let folder = tmp.path().join("x");
        std::fs::create_dir_all(folder.join("docs")).unwrap();
        std::fs::write(folder.join(SKILL_FILE), "---\nname: x\n---\nDo X").unwrap();
        std::fs::write(tmp.path().join("private.md"), "secret").unwrap();
        std::os::unix::fs::symlink(tmp.path().join("private.md"), folder.join("docs/ref.md"))
            .unwrap();
        let skill = Skill {
            name: "x".into(),
            description: "X".into(),
            body: String::new(),
            enabled: true,
            path: folder.join(SKILL_FILE),
            files: vec!["docs/ref.md".into()],
        };
        let listed = entry(&skill).unwrap();
        let uris: Vec<&str> = listed["resources"]
            .as_array()
            .unwrap()
            .iter()
            .map(|r| r["uri"].as_str().unwrap())
            .collect();
        assert_eq!(uris, ["skill://x/SKILL.md"]);
        assert_eq!(file_of(&folder, "docs/ref.md"), None);
    }
}
