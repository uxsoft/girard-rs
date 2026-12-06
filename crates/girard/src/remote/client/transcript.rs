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

impl Window {
    pub fn from_snapshot(snapshot: &Snapshot) -> Self {
        Self {
            first_ix: snapshot.first_ix,
            total: snapshot.total,
            items: snapshot.items.clone(),
        }
    }

    /// How many items before the window are not loaded.
    pub fn earlier(&self) -> u32 {
        self.first_ix
    }

    /// Applies an `items` event: upserts by index, and a `total` that drops
    /// whatever is past it (the conversation was rewound).
    pub fn apply(&mut self, upserts: &[ItemUpsert], total: Option<u32>) {
        if let Some(total) = total {
            if total < self.first_ix {
                self.first_ix = total;
                self.items.clear();
            } else {
                self.items.truncate((total - self.first_ix) as usize);
            }
            self.total = total;
        }
        for upsert in upserts {
            if self.items.is_empty() && upsert.ix < self.first_ix {
                self.first_ix = upsert.ix;
            }
            let Some(at) = upsert.ix.checked_sub(self.first_ix) else {
                // Before the loaded window: shown once it is loaded.
                continue;
            };
            let at = at as usize;
            if at >= self.items.len() {
                self.items.resize(
                    at + 1,
                    RemoteItem::Other {
                        label: String::new(),
                    },
                );
            }
            self.items[at] = upsert.item.clone();
        }
        self.total = self.total.max(self.first_ix + self.items.len() as u32);
    }

    /// Adds the earlier page `snapshot` holds in front of the window.
    pub fn prepend(&mut self, snapshot: &Snapshot) {
        if snapshot.first_ix >= self.first_ix {
            return;
        }
        let take = ((self.first_ix - snapshot.first_ix) as usize).min(snapshot.items.len());
        let mut items = snapshot.items[..take].to_vec();
        items.append(&mut self.items);
        self.items = items;
        self.first_ix = snapshot.first_ix;
        self.total = self.total.max(snapshot.total);
    }
}
