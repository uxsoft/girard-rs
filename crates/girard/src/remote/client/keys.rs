//! This computer's keys as a controller of other Girards: one Noise static
//! key and one relay key, the same for every computer it pairs with, like a
//! phone's (docs/remote-control.md, "Girard as a controller"). They are in
//! the keychain; every call here can block on an unlock prompt, so run it
//! off the UI thread.

use anyhow::Result;

use crate::remote::keys::{OnePresent, RemoteKeys, load_or_create_in};

/// The controller's keys.
pub type ControllerKeys = RemoteKeys;

/// The keychain service for the controller's keys.
pub fn service() -> String {
    format!("{}remote.controller", secrets::SERVICE_PREFIX)
}

/// The controller's keys, made and saved the first time.
pub fn load_or_create() -> Result<ControllerKeys> {
    load_or_create_in(
        &service(),
        "remote-computers",
        // Making new ones would silently cut off every computer paired
        // with this one; say what is wrong instead.
        OnePresent::Refuse(
            "One of the two remote-computers keys is missing from the keychain. Remove the \
             other one there to start over, then pair the computers again",
        ),
    )
}
