//! Board presentation order is independent of tickets rewritten by workflow tasks.
use super::{Stage, Ticket};
use crate::store;
use anyhow::{Result, bail};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;

const VERSION: u32 = 3;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BoardOrder {
    version: u32,
    columns: [Vec<String>; 7],
    /// Done lists its newest first; an order from before that is sorted once.
    /// A field rather than a version, so older Girards still read the order.
    #[serde(default)]
    done_newest_first: bool,
}

/// An order from before the Backlog column: version 2 has six columns,
/// version 1 five, from before the Code Review column too.
#[derive(Deserialize)]
struct Older {
    columns: Vec<Vec<String>>,
}

impl Older {
    /// Its To Do tickets moved to the Backlog (`kanban::load` does the same
    /// to the tickets), keeping their order; To Do starts empty.
    fn upgrade(self, version: u32) -> Result<BoardOrder> {
        let expected = if version == 1 { 5 } else { 6 };
        if self.columns.len() != expected {
            bail!(
                "Board order version {version} has {} columns",
                self.columns.len()
            );
        }
        let mut old = self.columns.into_iter();
        let mut order = BoardOrder::default();
        let mut next = || old.next().unwrap_or_default();
        order.columns[Stage::Backlog.index()] = next();
        for stage in [
            Stage::Planning,
            Stage::InProgress,
            Stage::CodeReview,
            Stage::Merge,
            Stage::Done,
        ] {
            if stage == Stage::CodeReview && version == 1 {
                continue;
            }
            order.columns[stage.index()] = next();
        }
        Ok(order)
    }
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
            done_newest_first: false,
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
                VERSION => Ok(serde_json::from_slice(&bytes)?),
                version @ (1 | 2) => serde_json::from_slice::<Older>(&bytes)?.upgrade(version),
                version => bail!("Unsupported board order version {version}"),
            },
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(error) => Err(error.into()),
        }
    }

    pub fn save(&self, project: &str) -> Result<()> {
        store::write_json(
            &store::data_dir()
                .join("board-order")
                .join(format!("{project}.json")),
            self,
        )
    }

    pub fn column(&self, stage: Stage) -> &[String] {
        &self.columns[stage.index()]
    }

    /// Ticket metadata owns stage membership. Existing order wins, then newly
    /// discovered tickets append in the caller's stable loaded/insertion order,
    /// or lead in Done, the last done first.
    pub fn reconcile(&mut self, project: &str, tickets: &[Ticket]) {
        if !std::mem::replace(&mut self.done_newest_first, true) {
            self.columns[Stage::Done.index()].clear();
        }
        for stage in Stage::ALL {
            let mut eligible: Vec<_> = tickets
                .iter()
                .filter(|t| t.project_id == project && t.stage == stage)
                .collect();
            if stage == Stage::Done {
                eligible.sort_by_key(|t| std::cmp::Reverse(t.entered_stage()));
            }
            let eligible = eligible.into_iter();
            let ids: Vec<_> = eligible.map(|t| t.id.as_str()).collect();
            let valid: HashSet<_> = ids.iter().copied().collect();
            let column = &mut self.columns[stage.index()];
            let mut seen = HashSet::new();
            column.retain(|id| valid.contains(id.as_str()) && seen.insert(id.clone()));
            let new = ids.into_iter().filter(|id| seen.insert((*id).to_owned()));
            let at = if stage == Stage::Done {
                0
            } else {
                column.len()
            };
            let new: Vec<_> = new.map(str::to_owned).collect();
            column.splice(at..at, new);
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
                ticket.stage = Stage::Todo;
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
    fn done_leads_with_its_newest_unless_moved_by_hand() {
        let (project, mut tickets) = tickets();
        let mut order = BoardOrder::default();
        // An order from before, oldest first, is sorted once.
        order.columns[Stage::Done.index()] = vec!["a".into(), "b".into()];
        tickets[0].set_stage(Stage::Done);
        tickets[1].set_stage(Stage::Done);
        tickets[1].stages.last_mut().unwrap().at += chrono::Duration::minutes(1);
        order.reconcile(&project.id, &tickets);
        assert_eq!(order.column(Stage::Done), ["b", "a"]);
        // By hand, it stays, with the next one on top.
        order.place("a", Stage::Done, Some("b"));
        tickets[2].set_stage(Stage::Done);
        tickets[2].stages.last_mut().unwrap().at += chrono::Duration::minutes(2);
        order.reconcile(&project.id, &tickets);
        assert_eq!(order.column(Stage::Done), ["c", "a", "b"]);
        let json = serde_json::to_string(&order).unwrap();
        let mut again: BoardOrder = serde_json::from_str(&json).unwrap();
        again.reconcile(&project.id, &tickets);
        assert_eq!(again, order);
    }

    #[test]
    fn moves_to_the_top_anchor_on_the_first_and_to_the_bottom_append() {
        let (project, tickets) = tickets();
        let mut order = BoardOrder::default();
        order.reconcile(&project.id, &tickets);
        let top = |order: &BoardOrder| order.column(Stage::Todo).first().cloned();
        order.place("c", Stage::Todo, top(&order).as_deref());
        assert_eq!(order.column(Stage::Todo), ["c", "a", "b"]);
        // Already on top: its own anchor leaves it there.
        order.place("c", Stage::Todo, top(&order).as_deref());
        assert_eq!(order.column(Stage::Todo), ["c", "a", "b"]);
        order.place("c", Stage::Todo, None);
        assert_eq!(order.column(Stage::Todo), ["a", "b", "c"]);
        order.place("c", Stage::Todo, None);
        assert_eq!(order.column(Stage::Todo), ["a", "b", "c"]);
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
        order.columns[Stage::Todo.index()].extend(["c".into(), "deleted".into()]);
        order.columns[Stage::Planning.index()].push("a".into());
        order.reconcile(&project.id, &tickets);
        assert_eq!(order.column(Stage::Todo), ["c", "a", "b"]);
        assert!(order.column(Stage::Planning).is_empty());
        order.version = 4;
        order.save(&project.id).unwrap();
        assert!(BoardOrder::load(&project.id).is_err());
    }

    #[test]
    fn older_orders_move_to_do_into_the_backlog() {
        let temp = tempfile::tempdir().unwrap();
        let _data = store::TestDataDir::new(temp.path().into());
        let path = store::data_dir().join("board-order").join("p.json");
        let write = |json: serde_json::Value| store::write_json(&path, &json).unwrap();
        write(serde_json::json!({
            "version": 2,
            "columns": [["a", "b"], ["c"], ["d"], ["e"], ["f"], ["g"]],
        }));
        let order = BoardOrder::load("p").unwrap();
        assert_eq!(order.version, VERSION);
        assert_eq!(order.column(Stage::Backlog), ["a", "b"]);
        assert!(order.column(Stage::Todo).is_empty());
        assert_eq!(order.column(Stage::Planning), ["c"]);
        assert_eq!(order.column(Stage::CodeReview), ["e"]);
        assert_eq!(order.column(Stage::Done), ["g"]);
        write(serde_json::json!({
            "version": 1,
            "columns": [["a"], ["c"], ["d"], ["f"], ["g"]],
        }));
        let order = BoardOrder::load("p").unwrap();
        assert_eq!(order.column(Stage::Backlog), ["a"]);
        assert_eq!(order.column(Stage::InProgress), ["d"]);
        assert!(order.column(Stage::CodeReview).is_empty());
        assert_eq!(order.column(Stage::Merge), ["f"]);
        write(serde_json::json!({ "version": 2, "columns": [["a"]] }));
        assert!(BoardOrder::load("p").is_err());
    }
}
