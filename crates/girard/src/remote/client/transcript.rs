//! A remote session's transcript as far as this computer has loaded it: a
//! window of the host's items, kept current from `items` upserts.

use remote_protocol::rpc::{ItemUpsert, RemoteItem, Snapshot};

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Window {
    /// The index of `items[0]` in the host's transcript.
    pub first_ix: u32,
    /// How many items the host's transcript has.
    pub total: u32,
    pub items: Vec<RemoteItem>,
}

/// What [`Window::apply`] did.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Applied {
    /// The first row (an index in the window, after applying) that changed.
    pub from: Option<usize>,
    /// An upsert landed past the end of the window, so rows between are
    /// missing: the window is behind and needs its latest page again.
    pub gap: bool,
}

/// How [`Window::prepend`] went.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Prepended {
    /// This many rows went in front.
    Rows(usize),
    /// The page didn't reach the window (the conversation got shorter
    /// meanwhile): the window was replaced by it.
    Replaced,
}

impl Window {
    pub fn from_snapshot(snapshot: &Snapshot) -> Self {
        Self {
            first_ix: snapshot.first_ix,
            total: snapshot.total,
            items: snapshot.items.clone(),
        }
    }

    fn end(&self) -> u32 {
        self.first_ix + self.items.len() as u32
    }

    /// Applies an `items` event: upserts by index, and a `total` that drops
    /// whatever is past it (the conversation was rewound). An upsert that
    /// would leave a hole is not applied; [`Applied::gap`] says so.
    pub fn apply(&mut self, upserts: &[ItemUpsert], total: Option<u32>) -> Applied {
        let mut applied = Applied::default();
        let changed = |at: usize, applied: &mut Applied| {
            applied.from = Some(applied.from.map_or(at, |f: usize| f.min(at)));
        };
        if let Some(total) = total {
            if total < self.end() {
                if total < self.first_ix {
                    self.first_ix = total;
                    self.items.clear();
                } else {
                    self.items.truncate((total - self.first_ix) as usize);
                }
                changed(self.items.len(), &mut applied);
            }
            self.total = total;
        }
        let mut upserts: Vec<&ItemUpsert> = upserts.iter().collect();
        upserts.sort_by_key(|u| u.ix);
        for upsert in upserts {
            if self.items.is_empty() && upsert.ix < self.first_ix {
                self.first_ix = upsert.ix;
            }
            let Some(at) = upsert.ix.checked_sub(self.first_ix) else {
                // Before the loaded window: shown once it is loaded.
                continue;
            };
            let at = at as usize;
            match at.cmp(&self.items.len()) {
                std::cmp::Ordering::Less => self.items[at] = upsert.item.clone(),
                std::cmp::Ordering::Equal => self.items.push(upsert.item.clone()),
                std::cmp::Ordering::Greater => {
                    applied.gap = true;
                    continue;
                }
            }
            changed(at, &mut applied);
        }
        self.total = self.total.max(self.end());
        applied
    }

    /// Adds the earlier page `snapshot` holds in front of the window.
    pub fn prepend(&mut self, snapshot: &Snapshot) -> Prepended {
        if snapshot.first_ix >= self.first_ix {
            return Prepended::Rows(0);
        }
        let gap = (self.first_ix - snapshot.first_ix) as usize;
        if snapshot.items.len() < gap {
            // Shorter than the gap: the window's indices are stale.
            *self = Self::from_snapshot(snapshot);
            return Prepended::Replaced;
        }
        let mut items = snapshot.items[..gap].to_vec();
        items.append(&mut self.items);
        self.items = items;
        self.first_ix = snapshot.first_ix;
        self.total = self.total.max(snapshot.total);
        Prepended::Rows(gap)
    }

    /// Takes in the latest page after a reconnect, keeping earlier pages
    /// already loaded when it joins up with them. The first changed row, or
    /// `None` when the window was replaced.
    pub fn merge_latest(&mut self, snapshot: &Snapshot) -> Option<usize> {
        if snapshot.first_ix < self.first_ix || snapshot.first_ix > self.end() {
            *self = Self::from_snapshot(snapshot);
            return None;
        }
        let upserts: Vec<ItemUpsert> = snapshot
            .items
            .iter()
            .enumerate()
            .map(|(i, item)| ItemUpsert {
                ix: snapshot.first_ix + i as u32,
                item: item.clone(),
            })
            .collect();
        let from = (snapshot.first_ix - self.first_ix) as usize;
        let applied = self.apply(&upserts, Some(snapshot.total));
        Some(applied.from.map_or(from, |f| f.min(from)))
    }
}
