use super::*;

/// Clone initialization never replaces existing files or traverses symlinks.
pub fn initialize(path: &Path, config: &AssistantConfig) -> Result<Snapshot> {
    initialize_files(path, config)?;
    read_snapshot(path)
}

pub(super) fn initialize_files(path: &Path, config: &AssistantConfig) -> Result<()> {
    git(path, &["rev-parse", "--show-toplevel"])?;
    migrate_repository(path)?;
    for (name, contents) in [
        ("assistant.json", serde_json::to_string_pretty(config)?),
        ("instructions.md", DEFAULT_INSTRUCTIONS.into()),
        ("icon.svg", DEFAULT_ICON.into()),
        ("mcp.json", "{\"servers\": []}\n".into()),
        (
            "memory/README.md",
            "# Memory\n\nKeep durable knowledge in Markdown files in this directory.\n".into(),
        ),
    ] {
        let file = safe_file(path, name)?;
        if !file.exists() {
            store::write_atomic(&file, contents.as_bytes())?;
        }
    }
    Ok(())
}

/// Renames `agent.json` from before agents became assistants to
/// `assistant.json`; the next sync commits the rename.
pub(super) fn migrate_repository(root: &Path) -> Result<()> {
    let config = safe_file(root, "assistant.json")?;
    let legacy = safe_file(root, "agent.json")?;
    if !config.exists() && legacy.is_file() {
        std::fs::rename(legacy, config).context("Renaming agent.json to assistant.json")?;
    }
    Ok(())
}

pub fn safe_file(root: &Path, relative: &str) -> Result<PathBuf> {
    let relative = Path::new(relative);
    ensure!(!relative.as_os_str().is_empty(), "Choose a file name.");
    ensure!(
        relative
            .components()
            .all(|c| matches!(c, Component::Normal(_))),
        "Use a relative file path without '..'."
    );
    let mut path = root.to_path_buf();
    for component in relative.components() {
        path.push(component);
        if let Ok(meta) = std::fs::symlink_metadata(&path) {
            ensure!(
                !meta.file_type().is_symlink(),
                "Assistant files cannot be symlinks: {}",
                path.display()
            );
        }
    }
    Ok(path)
}

pub(super) fn read_text(root: &Path, relative: &str) -> Result<String> {
    let path = safe_file(root, relative)?;
    ensure!(
        std::fs::metadata(&path)?.len() <= 1024 * 1024,
        "{relative} exceeds 1 MiB."
    );
    std::fs::read_to_string(path).with_context(|| format!("Reading {relative}"))
}

pub fn validate_config(config: &AssistantConfig) -> Result<()> {
    ensure!(
        !config.name.trim().is_empty(),
        "Assistant name cannot be empty."
    );
    ensure!(
        config.name.chars().count() <= 120,
        "Assistant name is limited to 120 characters."
    );
    if let Some(mode) = &config.mode {
        let harness = crate::harnesses::get(config.harness);
        ensure!(
            harness.modes().iter().any(|m| m.id == *mode),
            "Unknown mode for {}: {mode}",
            config.harness.label()
        );
    }
    Ok(())
}

pub fn validate_edit(root: &Path, relative: &str, text: &str) -> Result<()> {
    safe_file(root, relative)?;
    ensure!(
        text.len() <= 1024 * 1024,
        "Assistant files are limited to 1 MiB."
    );
    match relative {
        "assistant.json" => {
            validate_config(&serde_json::from_str(text).context("Invalid assistant.json")?)
        }
        "mcp.json" => {
            crate::mcp::validate_file(&serde_json::from_str(text).context("Invalid mcp.json")?)
        }
        "icon.svg" => {
            render_icon(text.as_bytes())?;
            Ok(())
        }
        "instructions.md" => Ok(()),
        name if name.starts_with("memory/") && name.ends_with(".md") => Ok(()),
        _ => bail!(
            "Choose assistant.json, instructions.md, icon.svg, mcp.json, or a Markdown file under memory/."
        ),
    }
}

pub fn read_snapshot(root: &Path) -> Result<Snapshot> {
    read_snapshot_in(root, &store::data_dir().join("assistant-icons"))
}

pub(super) fn read_snapshot_in(root: &Path, cache: &Path) -> Result<Snapshot> {
    let config: AssistantConfig = serde_json::from_str(&read_text(root, "assistant.json")?)
        .context("Invalid assistant.json")?;
    validate_config(&config)?;
    let instructions = read_text(root, "instructions.md")?;
    ensure!(
        instructions.len() <= 64 * 1024,
        "instructions.md exceeds 64 KiB; keep instructions concise."
    );
    let mcp: McpFile =
        serde_json::from_str(&read_text(root, "mcp.json")?).context("Invalid mcp.json")?;
    crate::mcp::validate_file(&mcp)?;
    let mut files = vec![
        "assistant.json".into(),
        "instructions.md".into(),
        "icon.svg".into(),
        "mcp.json".into(),
    ];
    collect_markdown(root, "memory", &mut files)?;
    files.sort();
    let memory_index = files
        .iter()
        .filter(|f| f.starts_with("memory/"))
        .cloned()
        .collect::<Vec<_>>()
        .join("\n");
    let index = if files.iter().any(|f| f == "memory/index.md") {
        read_text(root, "memory/index.md")?
    } else {
        String::new()
    };
    let context = format!(
        "[Wisp persistent assistant context]\nYour name is {}. Your working folder is your dedicated assistant repository. \
         assistant.json stores your name, default harness/provider/model/mode and the global skills you may use; icon.svg is your self-contained SVG icon; \
         instructions.md stores your instructions; mcp.json stores MCP definitions \
         using the servers array with id, name, enabled, kind (stdio/http), command, args, url, value_names. \
         MCP secret values belong in the app keychain, never repository files. \
         Global MCP servers are inherited; matching IDs override them. \
         You may edit your own name, icon, instructions, MCP definitions, and memory through file tools. \
         All non-ignored changes are automatically committed and pushed after your turn; do not run Git sync yourself. \
         Keep useful durable memory in memory/*.md and maintain memory/index.md as a concise index. \
         Read relevant memory before working. Preserve memory before compacting.\n\nInstructions:\n{}\n\nMemory files:\n{}\n\nMemory index:\n{}\n[End Wisp context]\n",
        config.name, instructions, memory_index, index,
    );
    ensure!(
        context.len() <= 128 * 1024,
        "Assistant context exceeds 128 KiB; shorten instructions or memory/index.md."
    );
    let mut revision = DefaultHasher::new();
    instructions.hash(&mut revision);
    serde_json::to_vec(&config)?.hash(&mut revision);
    serde_json::to_vec(&mcp)?.hash(&mut revision);
    for file in files.iter().filter(|f| f.starts_with("memory/")) {
        file.hash(&mut revision);
        read_text(root, file)?.hash(&mut revision);
    }
    let revision = revision.finish();
    let (icon, icon_error) =
        match read_text(root, "icon.svg").and_then(|svg| cache_icon(svg.as_bytes(), cache)) {
            Ok(icon) => (Some(icon), None),
            Err(e) => (None, Some(format!("Invalid icon.svg: {e:#}"))),
        };
    Ok(Snapshot {
        config,
        instructions,
        mcp,
        files,
        context,
        revision,
        icon,
        icon_error,
    })
}

/// Adds global skill `name` to the skills `assistant.json` at `root` allows,
/// when that list is narrowed; true when it changed.
pub(super) fn allow_skill(root: &Path, name: &str) -> Result<bool> {
    let mut config: AssistantConfig = serde_json::from_str(&read_text(root, "assistant.json")?)
        .context("Invalid assistant.json")?;
    let Some(skills) = &mut config.skills else {
        return Ok(false);
    };
    if !skills.insert(name.to_string()) {
        return Ok(false);
    }
    let text = serde_json::to_string_pretty(&config)? + "\n";
    store::write_atomic(&safe_file(root, "assistant.json")?, text.as_bytes())?;
    Ok(true)
}

pub(super) fn collect_markdown(root: &Path, relative: &str, out: &mut Vec<String>) -> Result<()> {
    let path = safe_file(root, relative)?;
    if !path.exists() {
        return Ok(());
    }
    for entry in std::fs::read_dir(path)? {
        let entry = entry?;
        let kind = entry.file_type()?;
        ensure!(!kind.is_symlink(), "Assistant files cannot be symlinks.");
        let name = format!("{relative}/{}", entry.file_name().to_string_lossy());
        if kind.is_dir() {
            ensure!(
                Path::new(&name).components().count() <= 12,
                "Assistant directories are too deeply nested."
            );
            collect_markdown(root, &name, out)?;
        } else if name.ends_with(".md") {
            ensure!(out.len() < 2000, "Too many assistant Markdown files.");
            out.push(name);
        }
    }
    Ok(())
}
