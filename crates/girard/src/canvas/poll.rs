//! The loop that keeps a canvas viewer fresh: it refreshes once as it opens,
//! then every so often while it shows, and stops once the viewer is gone.

use std::time::{Duration, Instant};

use gpui_kit::*;

/// Runs `refresh` at once, then every `every` whether or not the view was
/// drawn lately, until the view is gone. For documents, whose check is one
/// look at the file's stamp: canvas tabs are cached views, so one that sits
/// unchanged on screen isn't drawn again and would look hidden to [`poll`].
pub(super) async fn follow<V: 'static, C: AppContext>(
    this: &WeakEntity<V>,
    cx: &mut C,
    every: Duration,
    mut refresh: impl AsyncFnMut(&mut C, bool) -> anyhow::Result<()>,
) {
    let executor = this
        .read_with(cx, |_, cx| cx.background_executor().clone())
        .ok();
    let Some(executor) = executor else {
        return;
    };
    let mut first = true;
    while this.upgrade().is_some() && refresh(cx, first).await.is_ok() {
        first = false;
        executor.timer(every).await;
    }
}

/// Runs `refresh` at once, then every `every` while the view was drawn
/// within `shown`, until the view is gone. `refresh` is told whether this is
/// its first run, and fails once the view is gone.
pub(super) async fn poll<V: 'static, C: AppContext>(
    this: &WeakEntity<V>,
    cx: &mut C,
    (every, shown): (Duration, Duration),
    drawn: fn(&V) -> Option<Instant>,
    mut refresh: impl AsyncFnMut(&mut C, bool) -> anyhow::Result<()>,
) {
    let executor = this
        .read_with(cx, |_, cx| cx.background_executor().clone())
        .ok();
    let Some(executor) = executor else {
        return;
    };
    let mut first = true;
    loop {
        let Ok(on_screen) = this.read_with(cx, |view, _| {
            drawn(view).is_some_and(|at| at.elapsed() < shown)
        }) else {
            break;
        };
        if first || on_screen {
            if refresh(cx, first).await.is_err() {
                break;
            }
            first = false;
        }
        executor.timer(every).await;
    }
}
