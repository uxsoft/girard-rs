//! The app-wide entities (agents, sandboxes, skills, images, containers),
//! each kept in a global: made by its module's `init` at startup, or on
//! first use when that wasn't called (tests).

use gpui_kit::*;

struct GlobalHub<T>(Entity<T>);
impl<T: 'static> Global for GlobalHub<T> {}

/// Makes `hub` the shared one.
pub(crate) fn set<T: 'static>(cx: &mut App, hub: Entity<T>) {
    cx.set_global(GlobalHub(hub));
}

/// The shared hub, made with `create` when there is none yet.
pub(crate) fn get_or_init<T: 'static>(
    cx: &mut App,
    create: impl FnOnce(&mut App) -> Entity<T>,
) -> Entity<T> {
    if let Some(hub) = try_get(cx) {
        return hub;
    }
    let hub = create(cx);
    set(cx, hub.clone());
    hub
}

/// The shared hub when it exists, for code that only reads.
pub(crate) fn try_get<T: 'static>(cx: &App) -> Option<Entity<T>> {
    cx.try_global::<GlobalHub<T>>().map(|hub| hub.0.clone())
}
