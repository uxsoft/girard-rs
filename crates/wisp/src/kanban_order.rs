//! Board presentation order is independent of tickets rewritten by workflow tasks.
use super::{Stage, Ticket};
use crate::store;
use anyhow::{Result, bail};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;

/// Version 2 added the Code Review column.
const VERSION: u32 = 2;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BoardOrder {
    version: u32,
    columns: [Vec<String>; 6],
}

/// Version 1 had no Code Review column.
#[derive(Deserialize)]
struct V1 {
    columns: [Vec<String>; 5],
}

#[derive(Deserialize)]
struct Version {
    version: u32,
}

impl Default for BoardOrder {
    fn default() -> Self {
        Self {
            version: VERSION,
            columns: Default::default(),
        }
    }
}

impl BoardOrder {
    pub fn load(project: &str) -> Result<Self> {
        let path = store::data_dir()
            .join("board-order")
            .join(format!("{project}.json"));
        match std::fs::read(path) {
            Ok(bytes) => match serde_json::from_slice::<Version>(&bytes)?.version {
                1 => {
                    let [todo, planning, progress, merge, done] =
                        serde_json::from_slice::<V1>(&bytes)?.columns;
                    Ok(Self {
                        version: VERSION,
                        columns: [todo, planning, progress, Vec::new(), merge, done],
                    })
                }
                VERSION => Ok(serde_json::from_slice(&bytes)?),
                version => bail!("Unsupported board order version {version}"),
            },
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(error) => Err(error.into()),
        }
    }

    pub fn save(&self, project: &str) -> Result<()> {
        store::write_atomic(
            &store::data_dir()
                .join("board-order")
                .join(format!("{project}.json")),
            &serde_json::to_vec_pretty(self)?,
        )
    }

    pub fn column(&self, stage: Stage) -> &[String] {
        &self.columns[stage.index()]
    }

    /// Ticket metadata owns stage membership. Existing order wins, then newly
    /// discovered tickets append in the caller's stable loaded/insertion order.
    pub fn reconcile(&mut self, project: &str, tickets: &[Ticket]) {
        for stage in Stage::ALL {
            let eligible = tickets
                .iter()
                .filter(|t| t.project_id == project && t.stage == stage);
            let ids: Vec<_> = eligible.map(|t| t.id.as_str()).collect();
            let valid: HashSet<_> = ids.iter().copied().collect();
            let column = &mut self.columns[stage.index()];
            let mut seen = HashSet::new();
            column.retain(|id| valid.contains(id.as_str()) && seen.insert(id.clone()));
            for id in ids {
                if seen.insert(id.to_owned()) {
                    column.push(id.to_owned());
                }
            }
        }
    }

    /// `before` is a stable ticket identity, not an index that can go stale while
    /// preparation runs. A missing anchor means append. Self-drops are no-ops.
    pub fn place(&mut self, id: &str, stage: Stage, before: Option<&str>) {
        if before == Some(id) {
            return;
        }
        for column in &mut self.columns {
            column.retain(|item| item != id);
        }
        let column = &mut self.columns[stage.index()];
        let index = before
            .and_then(|anchor| column.iter().position(|item| item == anchor))
            .unwrap_or(column.len());
        column.insert(index, id.to_owned());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::{AgentSetup, ProjectRecord};

    fn tickets() -> (ProjectRecord, Vec<Ticket>) {
        let project = ProjectRecord::new("Board".into(), "/unused".into());
        let tickets = ["a", "b", "c"]
            .into_iter()
            .map(|id| {
                let mut ticket =
                    Ticket::new(&project, id.into(), String::new(), AgentSetup::default());
                ticket.id = id.into();
                ticket
            })
            .collect();
        (project, tickets)
    }

    #[test]
    fn reorders_and_reconciles_workflow_changes() {
        let (project, mut tickets) = tickets();
        let mut order = BoardOrder::default();
        order.reconcile(&project.id, &tickets);
        order.place("c", Stage::Todo, Some("a"));
        assert_eq!(order.column(Stage::Todo), ["c", "a", "b"]);
        order.place("a", Stage::Todo, Some("a"));
        order.place("c", Stage::Todo, None);
        assert_eq!(order.column(Stage::Todo), ["a", "b", "c"]);
        tickets[1].stage = Stage::Planning;
        order.reconcile(&project.id, &tickets);
        assert_eq!(order.column(Stage::Todo), ["a", "c"]);
        assert_eq!(order.column(Stage::Planning), ["b"]);
        tickets[0].stage = Stage::Planning;
        order.reconcile(&project.id, &tickets);
        order.place("a", Stage::Planning, Some("b"));
        assert_eq!(order.column(Stage::Planning), ["a", "b"]);
        order.place("a", Stage::Planning, Some("deleted-anchor"));
        assert_eq!(order.column(Stage::Planning), ["b", "a"]);
    }

    #[test]
    fn persistence_and_stale_ids_do_not_change_ticket_membership() {
        let temp = tempfile::tempdir().unwrap();
        let _data = store::TestDataDir::new(temp.path().into());
        let (project, tickets) = tickets();
        let mut order = BoardOrder::load(&project.id).unwrap();
        order.reconcile(&project.id, &tickets);
        order.place("c", Stage::Todo, Some("a"));
        order.save(&project.id).unwrap();
        assert_eq!(BoardOrder::load(&project.id).unwrap(), order);
        order.columns[0].extend(["c".into(), "deleted".into()]);
        order.columns[1].push("a".into());
        order.reconcile(&project.id, &tickets);
        assert_eq!(order.column(Stage::Todo), ["c", "a", "b"]);
        assert!(order.column(Stage::Planning).is_empty());
        order.version = 3;
        order.save(&project.id).unwrap();
        assert!(BoardOrder::load(&project.id).is_err());
    }

    #[test]
    fn version_one_gains_an_empty_code_review_column() {
        let temp = tempfile::tempdir().unwrap();
        let _data = store::TestDataDir::new(temp.path().into());
        store::write_atomic(
            &store::data_dir().join("board-order").join("p.json"),
            br#"{"version":1,"columns":[["a"],["b"],["c"],["d"],["e"]]}"#,
        )
        .unwrap();
        let order = BoardOrder::load("p").unwrap();
        assert_eq!(order.version, 2);
        assert_eq!(order.column(Stage::InProgress), ["c"]);
        assert!(order.column(Stage::CodeReview).is_empty());
        assert_eq!(order.column(Stage::Merge), ["d"]);
        assert_eq!(order.column(Stage::Done), ["e"]);
    }
}
