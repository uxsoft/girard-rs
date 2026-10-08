use super::*;

pub fn load_registry() -> Vec<AgentRecord> {
    read_registry().unwrap_or_else(|e| {
        tracing::error!("Cannot read agent registry: {e:#}");
        Vec::new()
    })
}

pub(super) fn read_registry() -> Result<Vec<AgentRecord>> {
    match std::fs::read(store::data_dir().join("agents.json")) {
        Ok(bytes) => serde_json::from_slice(&bytes)
            .context("Invalid agents.json; restore the registry before registering agents"),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(e) => Err(e.into()),
    }
}

pub(super) fn save_registry(records: &[AgentRecord]) -> Result<()> {
    store::write_atomic(
        &store::data_dir().join("agents.json"),
        &serde_json::to_vec_pretty(records)?,
    )
}

#[cfg(test)]
mod tests {
    use super::{read_registry, save_registry};
    use crate::store;

    #[test]
    fn registry_uses_selected_app_directory() {
        let temp = tempfile::tempdir().unwrap();
        let _guard = store::TestDataDir::new(temp.path().to_path_buf());
        save_registry(&[]).unwrap();
        assert!(temp.path().join("agents.json").is_file());
        assert!(read_registry().unwrap().is_empty());
    }
}
