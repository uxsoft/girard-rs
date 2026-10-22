//! Global skills: `skills/<name>/SKILL.md` in Wisp's data directory, offered
//! to every session as an index in its context. Which ones are switched off
//! is kept in `skills.json`, so skills added later start on.

use std::collections::BTreeSet;
use std::path::PathBuf;

use anyhow::{Context as _, Result, bail, ensure};
use gpui_kit::*;
use serde::{Deserialize, Serialize};

use crate::store;

const DIR: &str = "skills";
const FILE: &str = "skills.json";
/// Longest skill name, in characters.
pub const MAX_NAME_CHARS: usize = 64;
/// Longest description, in characters.
pub const MAX_DESCRIPTION_CHARS: usize = 1024;
/// Largest SKILL.md, in bytes.
pub const MAX_FILE_BYTES: usize = 64 * 1024;

#[derive(Clone, Debug, PartialEq)]
pub struct Skill {
    pub name: String,
    pub description: String,
    pub body: String,
    pub enabled: bool,
    pub path: PathBuf,
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct Saved {
    #[serde(default)]
    disabled: BTreeSet<String>,
}

/// Whether `name` can name a skill folder: lowercase letters, digits and dashes.
pub fn validate_name(name: &str) -> Result<()> {
    ensure!(!name.is_empty(), "Give the skill a name.");
    ensure!(
        name.chars().count() <= MAX_NAME_CHARS,
        "Skill names are limited to {MAX_NAME_CHARS} characters."
    );
    ensure!(
        name.chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
            && !name.starts_with('-'),
        "Skill names use lowercase letters, digits and dashes, like `release-notes`."
    );
    Ok(())
}

/// Splits a SKILL.md into its front matter name and description, and body.
pub fn parse(text: &str) -> (Option<String>, Option<String>, String) {
    let Some(rest) = text
        .strip_prefix("---\n")
        .or_else(|| text.strip_prefix("---\r\n"))
    else {
        return (None, None, text.to_string());
    };
    let Some(end) = rest.find("\n---") else {
        return (None, None, text.to_string());
    };
    let (mut name, mut description) = (None, None);
    for line in rest[..end].lines() {
        let Some((key, value)) = line.split_once(':') else {
            continue;
        };
        let value = value.trim();
        let value = if value.starts_with('"') {
            serde_json::from_str::<String>(value).unwrap_or_else(|_| value.to_string())
        } else {
            value.trim_matches('\'').to_string()
        };
        match key.trim() {
            "name" => name = Some(value),
            "description" => description = Some(value),
            _ => {}
        }
    }
    let body = rest[end + 4..].trim_start_matches(['\r', '\n']).to_string();
    (name, description, body)
}

/// A SKILL.md with `name` and `description` in its front matter.
pub fn render(name: &str, description: &str, body: &str) -> String {
    let quote = |s: &str| serde_json::to_string(s).unwrap_or_default();
    format!(
        "---\nname: {}\ndescription: {}\n---\n\n{}\n",
        name,
        quote(description),
        body.trim_end()
    )
}

pub fn dir() -> PathBuf {
    store::data_dir().join(DIR)
}

fn disabled() -> BTreeSet<String> {
    store::read_json::<Saved>(&store::data_dir().join(FILE))
        .unwrap_or_default()
        .disabled
}

fn skill_file(name: &str) -> Result<PathBuf> {
    validate_name(name)?;
    crate::assistants::safe_file(&dir(), &format!("{name}/SKILL.md"))
}

/// Every global skill, by name.
pub fn load() -> Vec<Skill> {
    let disabled = disabled();
    let Ok(entries) = std::fs::read_dir(dir()) else {
        return Vec::new();
    };
    let mut skills: Vec<Skill> = entries
        .filter_map(|e| e.ok())
        .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
        .filter_map(|e| {
            let name = e.file_name().to_string_lossy().into_owned();
            let path = skill_file(&name).ok()?;
            let meta = std::fs::symlink_metadata(&path).ok()?;
            if !meta.is_file() || meta.len() as usize > MAX_FILE_BYTES {
                return None;
            }
            let text = std::fs::read_to_string(&path).ok()?;
            let (_, description, body) = parse(&text);
            Some(Skill {
                enabled: !disabled.contains(&name),
                description: description.unwrap_or_default(),
                name,
                body,
                path,
            })
        })
        .collect();
    skills.sort_by(|a, b| a.name.cmp(&b.name));
    skills
}

/// Creates or replaces skill `name`; returns its file.
pub fn save(name: &str, description: &str, body: &str) -> Result<PathBuf> {
    let description = description.split_whitespace().collect::<Vec<_>>().join(" ");
    ensure!(!description.is_empty(), "Describe when to use the skill.");
    ensure!(
        description.chars().count() <= MAX_DESCRIPTION_CHARS,
        "Descriptions are limited to {MAX_DESCRIPTION_CHARS} characters."
    );
    ensure!(!body.trim().is_empty(), "Write the skill's instructions.");
    let text = render(name, &description, body);
    ensure!(
        text.len() <= MAX_FILE_BYTES,
        "Skills are limited to {} KiB.",
        MAX_FILE_BYTES / 1024
    );
    let path = skill_file(name)?;
    store::write_atomic(&path, text.as_bytes())?;
    Ok(path)
}

pub fn delete(name: &str) -> Result<()> {
    let path = skill_file(name)?;
    let folder = path.parent().context("Skill folder")?;
    if !folder.exists() {
        bail!("There is no skill named {name}.");
    }
    std::fs::remove_dir_all(folder).with_context(|| format!("Deleting skill {name}"))?;
    set_enabled(name, true)
}

pub fn set_enabled(name: &str, on: bool) -> Result<()> {
    let mut saved = Saved {
        disabled: disabled(),
    };
    if on {
        saved.disabled.remove(name);
    } else {
        saved.disabled.insert(name.to_string());
    }
    store::write_json(&store::data_dir().join(FILE), &saved)
}

/// The index of `skills` that are on, for a session's context; empty when none are.
pub fn context_block(skills: &[Skill]) -> String {
    let lines: Vec<String> = skills
        .iter()
        .filter(|s| s.enabled)
        .map(|s| format!("- {}: {} ({})", s.name, s.description, s.path.display()))
        .collect();
    if lines.is_empty() {
        return String::new();
    }
    format!(
        "[Wisp global skills]\nThese skills are available in every conversation. When one fits the \
         task, read its SKILL.md file before using it.\n{}\n[End Wisp global skills]\n",
        lines.join("\n")
    )
}

/// `context` followed by the skills `block`, which may be empty.
pub fn with_context(context: Option<String>, block: &str) -> Option<String> {
    if block.is_empty() {
        return context;
    }
    Some(match context {
        Some(context) if !context.ends_with('\n') => format!("{context}\n{block}"),
        Some(context) => format!("{context}{block}"),
        None => block.to_string(),
    })
}

/// The skills as last read from disk, shared by settings, sessions and tools.
pub struct SkillHub {
    skills: Vec<Skill>,
}

struct GlobalSkills(Entity<SkillHub>);
impl Global for GlobalSkills {}

impl SkillHub {
    pub fn skills(&self) -> &[Skill] {
        &self.skills
    }

    pub fn reload(&mut self, cx: &mut Context<Self>) {
        let skills = load();
        if skills != self.skills {
            self.skills = skills;
            cx.notify();
        }
    }
}

pub fn init(cx: &mut App) {
    let hub = cx.new(|_| SkillHub { skills: load() });
    cx.set_global(GlobalSkills(hub));
}

/// The shared hub; created on first use when [`init`] wasn't called (tests).
pub fn hub(cx: &mut App) -> Entity<SkillHub> {
    if let Some(hub) = cx.try_global::<GlobalSkills>() {
        return hub.0.clone();
    }
    init(cx);
    cx.global::<GlobalSkills>().0.clone()
}

/// The context block for a new session, from the shared hub, limited to
/// the skills in `allowed` (`None` allows every skill).
pub fn context_for(cx: &App, allowed: Option<&BTreeSet<String>>) -> String {
    cx.try_global::<GlobalSkills>()
        .map(|hub| context_block(&allowed_skills(hub.0.read(cx).skills(), allowed)))
        .unwrap_or_default()
}

/// The `skills` that `allowed` lets through (`None` lets all through).
fn allowed_skills(skills: &[Skill], allowed: Option<&BTreeSet<String>>) -> Vec<Skill> {
    skills
        .iter()
        .filter(|s| allowed.is_none_or(|a| a.contains(&s.name)))
        .cloned()
        .collect()
}

/// Runs `change` and refreshes the hub, whatever the outcome.
pub fn change<T>(cx: &mut App, change: impl FnOnce() -> Result<T>) -> Result<T> {
    let result = change();
    hub(cx).update(cx, |hub, cx| hub.reload(cx));
    result
}

#[cfg(test)]
mod tests {
    use super::{
        BTreeSet, allowed_skills, context_block, delete, disabled, load, parse, render, save,
        set_enabled, store, validate_name, with_context,
    };

    #[test]
    fn front_matter_round_trips() {
        let text = render("notes", "Use: when \"writing\" notes", "Body\n");
        let (name, description, body) = parse(&text);
        assert_eq!(name.as_deref(), Some("notes"));
        assert_eq!(description.as_deref(), Some("Use: when \"writing\" notes"));
        assert_eq!(body, "Body\n");
        let (_, d, b) = parse("---\nname: x\ndescription: plain text\n---\nHi");
        assert_eq!((d.as_deref(), b.as_str()), (Some("plain text"), "Hi"));
        assert_eq!(parse("No front matter").2, "No front matter");
    }

    #[test]
    fn block_follows_other_context() {
        let plan = crate::kanban::PLAN_INSTRUCTIONS.to_string();
        assert_eq!(with_context(Some(plan.clone()), ""), Some(plan.clone()));
        assert_eq!(
            with_context(Some(plan.clone()), "[skills]\n"),
            Some(format!("{plan}\n[skills]\n"))
        );
        assert_eq!(with_context(Some("a\n".into()), "b"), Some("a\nb".into()));
        assert_eq!(with_context(None, "b"), Some("b".into()));
        assert_eq!(with_context(None, ""), None);
    }

    #[test]
    fn names_are_slugs() {
        assert!(validate_name("release-notes2").is_ok());
        for bad in ["", "../x", "a/b", "Upper", "-x", "a b", &"x".repeat(65)] {
            assert!(validate_name(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn saves_toggles_and_indexes() {
        let tmp = tempfile::tempdir().unwrap();
        let _dir = store::TestDataDir::new(tmp.path().into());
        save("alpha", "First\nskill", "Do A").unwrap();
        save("beta", "Second", "Do B").unwrap();
        assert!(save("gamma", " ", "x").is_err());
        let skills = load();
        assert_eq!(skills.len(), 2);
        assert_eq!(skills[0].description, "First skill");
        assert_eq!(skills[0].body, "Do A\n");
        set_enabled("beta", false).unwrap();
        let block = context_block(&load());
        assert!(block.contains("- alpha: First skill ("));
        assert!(!block.contains("beta"));
        set_enabled("alpha", false).unwrap();
        assert_eq!(context_block(&load()), "");
        delete("beta").unwrap();
        assert_eq!(load().len(), 1);
        assert!(!disabled().contains("beta"));
    }

    #[test]
    fn agents_see_only_allowed_skills() {
        let tmp = tempfile::tempdir().unwrap();
        let _dir = store::TestDataDir::new(tmp.path().into());
        save("alpha", "First", "Do A").unwrap();
        save("beta", "Second", "Do B").unwrap();
        save("gamma", "Third", "Do C").unwrap();
        set_enabled("gamma", false).unwrap();
        let skills = load();
        let allowed = BTreeSet::from(["beta".to_string(), "gamma".to_string()]);
        let block = context_block(&allowed_skills(&skills, Some(&allowed)));
        assert!(block.contains("- beta: Second ("));
        assert!(!block.contains("alpha"));
        // A skill switched off in settings stays off for every agent.
        assert!(!block.contains("gamma"));
        assert_eq!(allowed_skills(&skills, None).len(), 3);
        assert_eq!(
            context_block(&allowed_skills(&skills, Some(&BTreeSet::new()))),
            ""
        );
    }
}
