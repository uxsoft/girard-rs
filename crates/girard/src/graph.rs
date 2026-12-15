//! Microsoft 365 through Microsoft Graph: the `ms_graph` crate, and what
//! Settings shows and changes ([`hub`]).

pub use ms_graph::*;

pub mod hub;

pub use hub::{GraphHub, hub};

/// Loads the user's app and sign-in, so the tools work from the start.
pub fn init(cx: &mut gpui_kit::App) {
    hub(cx);
}
