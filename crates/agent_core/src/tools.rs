use std::path::PathBuf;

/// Locates a command-line tool: `env_override` if set, then PATH, then the
/// usual install locations a GUI app's PATH lacks (mise, npm, Homebrew).
pub fn find_tool(name: &str, env_override: &str) -> Option<PathBuf> {
    find_package_tool(name, env_override, None)
}

/// [`find_tool`] for a tool installed from the npm package `npm_package`,
/// which mise keeps in a directory of its own.
pub(crate) fn find_package_tool(
    name: &str,
    env_override: &str,
    npm_package: Option<&str>,
) -> Option<PathBuf> {
    if let Ok(p) = std::env::var(env_override)
        && !p.is_empty()
    {
        return Some(PathBuf::from(p));
    }
    let home = std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_default();
    let path_dirs = std::env::var_os("PATH")
        .map(|p| std::env::split_paths(&p).collect::<Vec<_>>())
        .unwrap_or_default();
    let mise = home.join(".local/share/mise/installs");
    let mut extra = vec![
        mise.join(format!("{name}/latest")),
        mise.join(format!("{name}/latest/bin")),
    ];
    // npm packages installed through mise (`npm:@openai/codex` is in
    // `npm-openai-codex`).
    if let Some(package) = npm_package {
        let dir = format!("npm-{}", package.trim_start_matches('@').replace('/', "-"));
        extra.push(mise.join(format!("{dir}/latest/node_modules/.bin")));
        extra.push(mise.join(format!("{dir}/latest/bin")));
    }
    extra.extend([
        home.join(".local/share/mise/shims"),
        home.join(".local/bin"),
        home.join(".claude/local"),
        home.join(".npm-global/bin"),
        home.join(".bun/bin"),
        PathBuf::from("/opt/homebrew/bin"),
        PathBuf::from("/usr/local/bin"),
        PathBuf::from("/usr/bin"),
    ]);
    path_dirs
        .into_iter()
        .chain(extra)
        .map(|d| d.join(name))
        .find(|p| p.is_file())
}
