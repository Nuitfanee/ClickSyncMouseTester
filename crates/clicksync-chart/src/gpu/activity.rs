//! UI-thread observations; counters never schedule work or retain GPU resources.
use serde::Serialize;
use std::cell::Cell;

#[derive(Clone, Copy, Default, Serialize)]
pub struct RendererActivity {
    pub created: u64,
    pub retired: u64,
    pub layer_allocations: u64,
    pub layer_releases: u64,
    pub size_commits: u64,
    pub layer_bytes: usize,
    pub peak_layer_bytes: usize,
}

thread_local! {
    static ACTIVITY: Cell<RendererActivity> = Cell::default();
}

pub fn renderer_activity() -> RendererActivity {
    ACTIVITY.get()
}

pub(super) fn observe(update: impl FnOnce(&mut RendererActivity)) {
    ACTIVITY.with(|activity| {
        let mut value = activity.get();
        update(&mut value);
        activity.set(value);
    });
}
