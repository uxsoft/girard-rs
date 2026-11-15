//! Microsoft 365 through Microsoft Graph, with an Entra app the user
//! registers in their own tenant: the areas agents may use and the
//! delegated permissions each needs ([`Area`]), the saved settings
//! ([`GraphConfig`]), signing in ([`auth`]), the connection Girard's
//! `microsoft365` tools call Graph through ([`client`]), what Settings
//! shows and changes ([`hub`]), and the tools themselves ([`api`]).

use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};

pub mod api;
pub mod auth;
pub mod client;
pub mod hub;
pub mod setup;
pub mod text;

pub use hub::{GraphHub, hub};

/// Loads the user's app and sign-in, so the tools work from the start.
pub fn init(cx: &mut gpui_kit::App) {
    hub(cx);
}

/// A delegated Microsoft Graph permission.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Scope {
    pub name: &'static str,
    /// Whether a tenant admin has to approve it for users.
    pub admin: bool,
}

/// What every sign-in asks for: the user's profile, and a refresh token.
pub const BASE_SCOPES: [&str; 2] = ["User.Read", "offline_access"];

/// A part of Microsoft 365 the user lets agents use.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Area {
    Mail,
    Calendar,
    Meetings,
    Chats,
    Channels,
    Files,
    People,
    Tasks,
    Search,
}

impl Area {
    pub const ALL: [Area; 9] = [
        Area::Mail,
        Area::Calendar,
        Area::Meetings,
        Area::Chats,
        Area::Channels,
        Area::Files,
        Area::People,
        Area::Tasks,
        Area::Search,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Area::Mail => "Mail",
            Area::Calendar => "Calendar",
            Area::Meetings => "Meetings & transcripts",
            Area::Chats => "Teams chats",
            Area::Channels => "Teams channels",
            Area::Files => "OneDrive & SharePoint",
            Area::People => "People & presence",
            Area::Tasks => "To Do & Planner",
            Area::Search => "Microsoft Search",
        }
    }

    /// What agents can do with it; writes always ask the user first.
    pub fn description(self) -> &'static str {
        match self {
            Area::Mail => "Search, read and draft mail · send, reply, move and flag",
            Area::Calendar => "Events, free/busy and meeting times · create, change and respond",
            Area::Meetings => "Teams meetings, their transcripts and recordings",
            Area::Chats => "Read chats · send messages",
            Area::Channels => "Teams and channels, their messages · post and reply",
            Area::Files => "Search and read files you can open",
            Area::People => "People, the org chart, presence and contacts",
            Area::Tasks => "To Do lists and Planner tasks · create and update",
            Area::Search => "One search across mail, chats, events and files",
        }
    }

    pub fn scopes(self) -> &'static [Scope] {
        match self {
            Area::Mail => &[
                Scope {
                    name: "Mail.ReadWrite",
                    admin: false,
                },
                Scope {
                    name: "Mail.Send",
                    admin: false,
                },
            ],
            Area::Calendar => &[Scope {
                name: "Calendars.ReadWrite",
                admin: false,
            }],
            Area::Meetings => &[
                Scope {
                    name: "OnlineMeetings.Read",
                    admin: false,
                },
                Scope {
                    name: "OnlineMeetingTranscript.Read.All",
                    admin: true,
                },
                Scope {
                    name: "OnlineMeetingRecording.Read.All",
                    admin: true,
                },
            ],
            Area::Chats => &[Scope {
                name: "Chat.ReadWrite",
                admin: false,
            }],
            Area::Channels => &[
                Scope {
                    name: "Team.ReadBasic.All",
                    admin: false,
                },
                Scope {
                    name: "Channel.ReadBasic.All",
                    admin: false,
                },
                Scope {
                    name: "ChannelMessage.Read.All",
                    admin: true,
                },
                Scope {
                    name: "ChannelMessage.Send",
                    admin: false,
                },
            ],
            Area::Files => &[
                Scope {
                    name: "Files.Read.All",
                    admin: false,
                },
                Scope {
                    name: "Sites.Read.All",
                    admin: false,
                },
            ],
            Area::People => &[
                Scope {
                    name: "People.Read",
                    admin: false,
                },
                Scope {
                    name: "User.ReadBasic.All",
                    admin: false,
                },
                Scope {
                    name: "Presence.Read.All",
                    admin: false,
                },
                Scope {
                    name: "Contacts.Read",
                    admin: false,
                },
            ],
            Area::Tasks => &[Scope {
                name: "Tasks.ReadWrite",
                admin: false,
            }],
            // Searches what the other areas let the user read.
            Area::Search => &[],
        }
    }
}

/// The delegated permissions `areas` need, without duplicates, in area order.
pub fn scopes_for(areas: &BTreeSet<Area>) -> Vec<Scope> {
    let mut scopes: Vec<Scope> = Vec::new();
    for area in Area::ALL.iter().filter(|a| areas.contains(a)) {
        for scope in area.scopes() {
            if !scopes.iter().any(|s| s.name == scope.name) {
                scopes.push(*scope);
            }
        }
    }
    scopes
}

/// What sign-in asks for, for `areas`.
pub fn requested_scopes(areas: &BTreeSet<Area>) -> Vec<String> {
    scopes_for(areas)
        .into_iter()
        .map(|s| s.name.to_string())
        .chain(BASE_SCOPES.iter().map(|s| s.to_string()))
        .collect()
}

/// The user's Entra app and the areas agents may use, saved in
/// `graph.json`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GraphConfig {
    /// The directory (tenant) id or a verified domain; `organizations`
    /// lets any work or school account sign in.
    #[serde(default)]
    pub tenant: String,
    /// The application (client) id of the app the user registered.
    #[serde(default)]
    pub client_id: String,
    #[serde(default)]
    pub areas: BTreeSet<Area>,
}

impl GraphConfig {
    /// Whether it names an app to sign in with.
    pub fn complete(&self) -> bool {
        !self.tenant.trim().is_empty() && !self.client_id.trim().is_empty()
    }
}

/// The areas new setups start with: everything that needs no admin.
pub fn default_areas() -> BTreeSet<Area> {
    Area::ALL
        .into_iter()
        .filter(|a| !matches!(a, Area::Channels))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scopes_are_deduplicated_and_marked() {
        let areas = BTreeSet::from([Area::Meetings, Area::Mail, Area::Search]);
        let names: Vec<_> = scopes_for(&areas).iter().map(|s| s.name).collect();
        assert_eq!(
            names,
            [
                "Mail.ReadWrite",
                "Mail.Send",
                "OnlineMeetings.Read",
                "OnlineMeetingTranscript.Read.All",
                "OnlineMeetingRecording.Read.All"
            ]
        );
        assert!(
            scopes_for(&areas)
                .iter()
                .filter(|s| s.admin)
                .all(|s| s.name.ends_with(".All"))
        );
        let requested = requested_scopes(&areas);
        assert!(requested.contains(&"offline_access".to_string()));
        assert!(requested.contains(&"User.Read".to_string()));
    }

    #[test]
    fn config_round_trips() {
        let config = GraphConfig {
            tenant: "contoso.onmicrosoft.com".into(),
            client_id: "3f2c9a41-7d1e-4b8a-9c55-1e0b6f7a2d90".into(),
            areas: default_areas(),
        };
        let json = serde_json::to_string(&config).unwrap();
        assert!(json.contains("\"mail\""));
        assert_eq!(serde_json::from_str::<GraphConfig>(&json).unwrap(), config);
        assert!(config.complete());
        assert!(!GraphConfig::default().complete());
    }
}
