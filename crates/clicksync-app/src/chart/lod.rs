//! Bounded viewport-only display approximation; exact queries retain source geometry.
use super::*;
mod spatial;
use clicksync_chart::gpu::{Instance, PreparedBlock, PreparedInstances, RenderSpec};
use std::{
    collections::{HashMap, VecDeque},
    sync::{Weak, atomic::AtomicU64},
};

const LIMIT: usize = 128 * 1024 * 1024;
const READERS: usize = 12;
const DAILY: usize = 100_000;
const RETRY_HEADROOM: usize = 1024 * 1024;
static SERIAL: AtomicU64 = AtomicU64::new(1);

#[derive(Clone, Debug)]
enum DisplayError {
    Resource(String),
    Invalid(String),
    Cancelled,
}
impl DisplayError {
    fn resource(&self) -> bool {
        matches!(self, Self::Resource(_))
    }
}
impl std::fmt::Display for DisplayError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Resource(message) | Self::Invalid(message) => f.write_str(message),
            Self::Cancelled => f.write_str("display cancelled"),
        }
    }
}
impl From<&str> for DisplayError {
    fn from(message: &str) -> Self {
        Self::Invalid(message.into())
    }
}
impl From<clicksync_core::BudgetExceeded> for DisplayError {
    fn from(error: clicksync_core::BudgetExceeded) -> Self {
        Self::Resource(error.to_string())
    }
}
impl From<std::collections::TryReserveError> for DisplayError {
    fn from(error: std::collections::TryReserveError) -> Self {
        Self::Resource(error.to_string())
    }
}
impl From<clicksync_chart::gpu::GpuError> for DisplayError {
    fn from(error: clicksync_chart::gpu::GpuError) -> Self {
        match error {
            clicksync_chart::gpu::GpuError::Budget(message) => Self::Resource(message),
            other => Self::Invalid(other.to_string()),
        }
    }
}
#[derive(Clone)]
struct Failure {
    error: DisplayError,
    available: usize,
}
impl Failure {
    fn recovered(&self, available: usize) -> bool {
        self.error.resource() && available.saturating_sub(self.available) >= RETRY_HEADROOM
    }
}

#[derive(Clone, Copy, Debug, Default, serde::Serialize, PartialEq, Eq)]
pub(crate) enum DisplayStatus {
    #[default]
    Idle,
    Computing,
    Ready,
    ResourceWait,
    Failed,
}

#[derive(Clone)]
struct Request {
    source: Weak<PreparedScene>,
    spatial: bool,
    spec: RenderSpec,
    serial: u64,
    cancel: Arc<AtomicBool>,
}
impl Request {
    fn matches(&self, source: &Arc<PreparedScene>, spec: &RenderSpec) -> bool {
        self.source.ptr_eq(&Arc::downgrade(source))
            && self.spec.viewport == spec.viewport
            && self.spec.width == spec.width
            && self.spec.height == spec.height
            && self.spec.device_epoch == spec.device_epoch
            && self.spec.y_down == spec.y_down
            && self.spec.radius == spec.radius
            && self.spec.line_width == spec.line_width
    }
}

pub(crate) struct Display {
    request: Request,
    pub scene: Arc<PreparedScene>,
    pub source_primitives: usize,
    pub display_primitives: usize,
    pub aggregated: bool,
    full_source: bool,
    _lease: clicksync_core::BudgetReservation,
    _directories: Vec<clicksync_core::BudgetReservation>,
}
impl Display {
    pub fn serial(&self) -> u64 {
        self.request.serial
    }
    fn matches(&self, source: &Arc<PreparedScene>, spec: &RenderSpec) -> bool {
        if self.request.matches(source, spec) {
            return true;
        }
        let previous = &self.request.spec;
        self.full_source
            && self.request.source.ptr_eq(&Arc::downgrade(source))
            && previous.viewport.width == spec.viewport.width
            && previous.viewport.height == spec.viewport.height
            && previous.width == spec.width
            && previous.height == spec.height
            && previous.device_epoch == spec.device_epoch
            && previous.y_down == spec.y_down
            && previous.radius == spec.radius
            && previous.line_width == spec.line_width
    }
    fn retained(display: &Arc<Self>) -> bool {
        Arc::strong_count(display) > 1
            || Arc::strong_count(&display.scene) > 1
            || display
                .scene
                .blocks
                .iter()
                .any(|block| block.key.kind & (1 << 19) != 0 && Arc::strong_count(block) > 1)
    }
}

#[derive(Default)]
struct State {
    target: Option<Request>,
    pending: Option<Request>,
    ready: VecDeque<Arc<Display>>,
    failed: Option<Failure>,
    changed: bool,
    closed: bool,
}

pub(crate) struct Handle {
    state: Arc<Mutex<State>>,
    mailbox: Arc<(Mutex<Mailbox>, Condvar)>,
    budget: Arc<clicksync_core::SharedByteBudget>,
}
impl Handle {
    pub fn choose(
        &self,
        source: &Arc<PreparedScene>,
        spatial: bool,
        spec: &RenderSpec,
    ) -> Option<Arc<Display>> {
        let mut state = self.state.lock().expect("display queue");
        if let Some(ready) = state
            .ready
            .iter()
            .find(|d| d.matches(source, spec))
            .cloned()
        {
            // A cached result is already usable, even when the intervening
            // viewport failed admission. Do not keep its failure/retry state.
            state.failed = None;
            if state
                .target
                .as_ref()
                .is_none_or(|target| target.serial != ready.serial())
            {
                if let Some(target) = &state.target {
                    target.cancel.store(true, Ordering::Release);
                }
                state.pending = None;
                state.target = Some(ready.request.clone());
            }
            return Some(ready);
        }
        let recovered = state
            .failed
            .as_ref()
            .is_some_and(|failure| failure.recovered(self.budget.available_bytes()));
        if recovered
            || state
                .target
                .as_ref()
                .is_none_or(|t| !t.matches(source, spec))
        {
            if let Some(old) = &state.target {
                old.cancel.store(true, Ordering::Release);
            }
            // Requests carry only Weak payload ownership: replacing pending on UI
            // cannot free a large source, result or geometry array.
            let request = Request {
                source: Arc::downgrade(source),
                spatial,
                spec: spec.clone(),
                serial: SERIAL.fetch_add(1, Ordering::Relaxed),
                cancel: Arc::new(AtomicBool::new(false)),
            };
            state.target = Some(request.clone());
            state.pending = Some(request);
            state.failed = None;
            drop(state);
            self.wake();
        }
        None
    }
    fn wake(&self) {
        self.mailbox.0.lock().expect("chart mailbox").reclaim = true;
        self.mailbox.1.notify_one();
    }
    pub fn take_changed(&self) -> bool {
        std::mem::take(&mut self.state.lock().unwrap().changed)
    }
    pub fn failed(&self) -> bool {
        self.state.lock().unwrap().failed.is_some()
    }
    pub fn status(&self) -> DisplayStatus {
        let state = self.state.lock().unwrap();
        if let Some(failure) = &state.failed {
            return if failure.error.resource() {
                DisplayStatus::ResourceWait
            } else {
                DisplayStatus::Failed
            };
        }
        let Some(target) = &state.target else {
            return DisplayStatus::Idle;
        };
        if state
            .ready
            .iter()
            .any(|display| display.serial() == target.serial)
        {
            DisplayStatus::Ready
        } else {
            DisplayStatus::Computing
        }
    }
    pub fn failure(&self) -> Option<String> {
        self.state
            .lock()
            .unwrap()
            .failed
            .as_ref()
            .map(|failure| failure.error.to_string())
    }
    pub fn retry(&self) {
        let mut state = self.state.lock().unwrap();
        if state.failed.take().is_none() {
            return;
        }
        state.pending = state.target.clone();
        drop(state);
        self.wake();
    }
    pub fn cancel(&self) {
        let mut state = self.state.lock().unwrap();
        if let Some(request) = state.target.take() {
            request.cancel.store(true, Ordering::Release);
        }
        state.pending = None;
        state.failed = None;
    }
}
impl Drop for Handle {
    fn drop(&mut self) {
        let mut state = self.state.lock().unwrap();
        state.closed = true;
        if let Some(request) = &state.target {
            request.cancel.store(true, Ordering::Release);
        }
        drop(state);
        self.wake();
    }
}

pub(crate) struct Service {
    readers: Mutex<Vec<Arc<Mutex<State>>>>,
    budget: Arc<clicksync_core::SharedByteBudget>,
    mailbox: Arc<(Mutex<Mailbox>, Condvar)>,
    updates: Arc<UpdateSignal>,
}
#[derive(Default)]
pub(super) struct Work {
    active: Option<(Arc<Mutex<State>>, Build)>,
    // The final strong reference is released only by ChartWorker, outside locks.
    retired: Vec<Arc<Display>>,
    next_reader: usize,
    pub(super) completed: u64,
    pub(super) max_step_us: u64,
}
impl Work {
    pub(super) fn needs_reap(&self) -> bool {
        !self.retired.is_empty()
    }
}
impl Service {
    pub(super) fn new(
        parent: Arc<clicksync_core::SharedByteBudget>,
        mailbox: Arc<(Mutex<Mailbox>, Condvar)>,
        updates: Arc<UpdateSignal>,
    ) -> Arc<Self> {
        Arc::new(Self {
            readers: Mutex::new(Vec::new()),
            budget: clicksync_core::SharedByteBudget::child(parent, LIMIT),
            mailbox,
            updates,
        })
    }
    pub fn handle(&self) -> Option<Arc<Handle>> {
        let mut readers = self.readers.lock().unwrap();
        // Closed entries remain owned by the worker until its next turn.
        if readers.len() >= READERS {
            return None;
        }
        let state = Arc::new(Mutex::new(State::default()));
        readers.push(state.clone());
        Some(Arc::new(Handle {
            state,
            mailbox: self.mailbox.clone(),
            budget: self.budget.clone(),
        }))
    }
    pub fn has_readers(&self) -> bool {
        !self.readers.lock().unwrap().is_empty()
    }
    pub(super) fn reserved_bytes(&self) -> usize {
        self.budget.reserved_bytes()
    }
    pub(super) fn reclaim(&self, work: &mut Work) {
        let readers = self.readers.lock().unwrap().clone();
        for reader in readers {
            let mut state = reader.lock().unwrap();
            let keep = state.target.as_ref().map(|r| r.serial);
            let mut index = 0;
            while index < state.ready.len() {
                if Some(state.ready[index].request.serial) != keep {
                    work.retired.push(state.ready.remove(index).unwrap());
                } else {
                    index += 1;
                }
            }
        }
        work.retired.retain(Display::retained);
    }
    pub(super) fn pending(&self, work: &Work) -> bool {
        work.active.is_some()
            || self.readers.lock().unwrap().iter().any(|r| {
                let r = r.lock().unwrap();
                r.closed || r.pending.is_some()
            })
    }
    pub(super) fn step(&self, work: &mut Work) {
        work.retired.retain(Display::retained);
        let mut closed = Vec::new();
        let readers = {
            let mut readers = self.readers.lock().unwrap();
            let mut index = 0;
            while index < readers.len() {
                if readers[index].lock().unwrap().closed {
                    closed.push(readers.remove(index));
                } else {
                    index += 1;
                }
            }
            readers.clone()
        };
        for reader in closed {
            let ready = std::mem::take(&mut reader.lock().unwrap().ready);
            work.retired.extend(ready);
        }
        // A failed request can recover after another reader releases its lease.
        for reader in &readers {
            let mut state = reader.lock().unwrap();
            if state
                .failed
                .as_ref()
                .is_some_and(|failure| failure.recovered(self.budget.available_bytes()))
            {
                state.failed = None;
                state.pending = state.target.clone();
            }
        }
        if work.active.is_none() {
            for offset in 0..readers.len() {
                let index = (work.next_reader + offset) % readers.len();
                let reader = &readers[index];
                let request = reader.lock().unwrap().pending.take();
                if let Some(request) = request {
                    // Retain the most recent viewport; retire the second before
                    // requesting replacement space. Active readers keep leases.
                    let old = {
                        let mut state = reader.lock().unwrap();
                        (state.ready.len() > 1).then(|| state.ready.pop_back().unwrap())
                    };
                    if let Some(old) = old {
                        work.retired.push(old);
                    }
                    work.retired.retain(Display::retained);
                    work.next_reader = index + 1;
                    match Build::new(request.clone(), self.budget.clone()) {
                        Ok(build) => work.active = Some((reader.clone(), build)),
                        Err(error) => self.fail(reader, &request, error),
                    }
                    break;
                }
            }
        }
        let Some((_, build)) = work.active.as_mut() else {
            return;
        };
        let started = Instant::now();
        let answer = build.step();
        work.max_step_us = work.max_step_us.max(started.elapsed().as_micros() as u64);
        if matches!(answer, Ok(false)) {
            return;
        }
        let (reader, build) = work.active.take().unwrap();
        let request = build.request.clone();
        let answer = answer.and_then(|_| build.finish());
        let mut state = reader.lock().unwrap();
        if !state.closed && !request.cancel.load(Ordering::Acquire) {
            match answer {
                Ok(result) => {
                    work.completed += 1;
                    state.ready.push_front(Arc::new(result));
                    while state.ready.len() > 2 {
                        work.retired.push(state.ready.pop_back().unwrap());
                    }
                    state.failed = None;
                }
                Err(error) => {
                    state.failed = Some(Failure {
                        error,
                        available: self.budget.available_bytes(),
                    })
                }
            }
            state.changed = true;
            drop(state);
            self.updates.notify();
        } else {
            drop(state);
            drop(answer);
        }
    }
    fn fail(&self, reader: &Arc<Mutex<State>>, request: &Request, error: DisplayError) {
        let mut state = reader.lock().unwrap();
        // Admission runs outside the UI queue lock. A viewport replacement or
        // close may win while allocation fails; only its own target may fail.
        if state.closed
            || request.cancel.load(Ordering::Acquire)
            || state.target.as_ref().is_none_or(|target| target.serial != request.serial)
        {
            return;
        }
        state.failed = Some(Failure {
            error,
            available: self.budget.available_bytes(),
        });
        state.changed = true;
        drop(state);
        self.updates.notify();
    }
}

pub(crate) fn needed(
    records: usize,
    visible_primitives: u64,
    pixels: u64,
    slow_observations: u32,
) -> bool {
    records > DAILY
        && slow_observations >= 2
        && visible_primitives > pixels.max(1).saturating_mul(8)
}
struct Build {
    spatial: Option<spatial::Spatial>,
    request: Request,
    source: Arc<PreparedScene>,
    budget: Arc<clicksync_core::SharedByteBudget>,
    block: usize,
    output: Vec<Arc<PreparedBlock>>,
    source_primitives: usize,
    display_primitives: usize,
    compact: Vec<Instance>,
    compact_kind: Option<u32>,
    compact_alpha: f32,
    compact_key: Option<clicksync_chart::gpu::BlockKey>,
    _compact_lease: clicksync_core::BudgetReservation,
    aggregated: bool,
    full_source: bool,
    restoring_sparse: Option<usize>,
    lease: clicksync_core::BudgetReservation,
    directories: Vec<clicksync_core::BudgetReservation>,
}
impl Build {
    fn new(
        request: Request,
        budget: Arc<clicksync_core::SharedByteBudget>,
    ) -> Result<Self, DisplayError> {
        request.spec.validate()?;
        let source = request.source.upgrade().ok_or("display source retired")?;
        let lease = budget.try_reserve(4096)?;
        let output = Vec::new();
        let compact_lease = budget.try_reserve(GEOMETRY_BLOCK * std::mem::size_of::<Instance>())?;
        let mut compact = Vec::new();
        compact.try_reserve_exact(GEOMETRY_BLOCK)?;
        Ok(Self {
            spatial: request.spatial.then(spatial::Spatial::new),
            request,
            source,
            budget,
            block: 0,
            output,
            source_primitives: 0,
            display_primitives: 0,
            compact,
            compact_kind: None,
            compact_alpha: 0.16,
            compact_key: None,
            _compact_lease: compact_lease,
            aggregated: false,
            full_source: true,
            restoring_sparse: None,
            lease,
            directories: Vec::new(),
        })
    }
    fn step(&mut self) -> Result<bool, DisplayError> {
        if self.request.cancel.load(Ordering::Acquire) {
            return Err(DisplayError::Cancelled);
        }
        let started = Instant::now();
        if let Some(mut index) = self.restoring_sparse {
            while index < self.source.blocks.len() {
                let block = &self.source.blocks[index];
                if block.instances.intersects(block.origin, &self.request.spec) {
                    self.push(block.clone())?;
                }
                index += 1;
                if index.is_multiple_of(128) && started.elapsed() >= Duration::from_millis(2) {
                    self.restoring_sparse = Some(index);
                    return Ok(false);
                }
            }
            return Ok(true);
        }
        while self.block < self.source.blocks.len() {
            if self.request.cancel.load(Ordering::Acquire) {
                return Err(DisplayError::Cancelled);
            }
            let block = &self.source.blocks[self.block];
            self.block += 1;
            self.full_source &= block.instances.contained(block.origin, &self.request.spec);
            if let Some(spatial) = &mut self.spatial {
                if block.instances.intersects(block.origin, &self.request.spec) {
                    self.source_primitives +=
                        spatial.collect(block, &self.request.spec, &self.budget)?;
                }
                if started.elapsed() >= Duration::from_millis(2) {
                    break;
                }
                continue;
            }
            if block.instances.intersects(block.origin, &self.request.spec) {
                self.source_primitives += block.instances.len();
                let reduced = reduce_block(
                    block,
                    &self.request.spec,
                    self.request.serial,
                    &self.budget,
                )?;
                let changed = !Arc::ptr_eq(&reduced, block);
                self.aggregated |= changed;
                self.display_primitives += reduced.instances.len();
                if changed {
                    let alpha = reduced.instances.stem_alpha(&self.request.spec);
                    if self.compact_kind != Some(reduced.key.kind) || self.compact_alpha != alpha {
                        self.flush()?;
                    }
                    self.compact_kind = Some(reduced.key.kind);
                    self.compact_alpha = alpha;
                    self.compact_key = Some(reduced.key);
                    let ox = reduced
                        .origin
                        .x
                        .relative_to(self.request.spec.viewport.origin.x);
                    let oy = reduced
                        .origin
                        .y
                        .relative_to(self.request.spec.viewport.origin.y);
                    for mut item in reduced.instances.iter().copied() {
                        item.a = [
                            (ox + f64::from(item.a[0])) as f32,
                            (oy + f64::from(item.a[1])) as f32,
                        ];
                        if item.kind != 5 {
                            item.b = [
                                (ox + f64::from(item.b[0])) as f32,
                                (oy + f64::from(item.b[1])) as f32,
                            ];
                        }
                        self.compact.push(item);
                        if self.compact.len() == GEOMETRY_BLOCK {
                            self.flush()?;
                        }
                    }
                } else {
                    self.flush()?;
                    self.push(reduced)?;
                }
            }
            if started.elapsed() >= Duration::from_millis(2) {
                break;
            }
        }
        if self.block == self.source.blocks.len() {
            if let Some(spatial) = &mut self.spatial
                && !spatial.prepared()
                && !spatial.prepare(&self.budget)?
            {
                return Ok(false);
            }
            if self.spatial.is_some() {
                for _ in 0..GEOMETRY_BLOCK {
                    let Some((item, mut key)) = self.spatial.as_mut().unwrap().next() else {
                        self.aggregated = self.display_primitives < self.source_primitives;
                        if !self.aggregated {
                            // A sparse zoom is exact, including the original
                            // block-local f32 transform. Do not keep a second
                            // viewport-relative rounding of its individual points.
                            self.output.clear();
                            self.compact.clear();
                            self.restoring_sparse = Some(0);
                            return Ok(false);
                        }
                        self.flush()?;
                        return Ok(true);
                    };
                    key.kind |= 1 << 19;
                    if self.compact_kind != Some(key.kind) {
                        self.flush()?;
                    }
                    self.compact_kind = Some(key.kind);
                    self.compact_key = Some(key);
                    self.compact.push(item);
                    self.display_primitives += 1;
                    if self.compact.len() == GEOMETRY_BLOCK {
                        self.flush()?;
                    }
                }
                // One output block is the scheduling unit; do not read the
                // clock for each point. The worker rechecks requests next turn.
                return Ok(false);
            }
            self.flush()?;
            return Ok(true);
        }
        Ok(false)
    }
    fn flush(&mut self) -> Result<(), DisplayError> {
        if self.compact.is_empty() {
            return Ok(());
        }
        let instances =
            PreparedInstances::try_build(self.compact.len(), Some(&self.budget), |out| {
                out.extend_from_slice(&self.compact)
            })?
            .with_stem_alpha(self.compact_alpha);
        let mut key = self.compact_key.unwrap();
        key.id = self.output.len();
        self.push(Arc::new(PreparedBlock {
            key,
            content_version: self.request.serial,
            origin: self.request.spec.viewport.origin,
            instances,
        }))?;
        self.compact.clear();
        Ok(())
    }
    fn push(&mut self, block: Arc<PreparedBlock>) -> Result<(), DisplayError> {
        if self.output.len() == self.output.capacity() {
            let lease = self
                .budget
                .try_reserve(128 * std::mem::size_of::<Arc<PreparedBlock>>())?;
            self.output.try_reserve_exact(128)?;
            self.directories.push(lease);
        }
        self.output.push(block);
        Ok(())
    }
    fn finish(self) -> Result<Display, DisplayError> {
        if self.request.cancel.load(Ordering::Acquire) {
            return Err(DisplayError::Cancelled);
        }
        let scene = Arc::new(PreparedScene {
            state: self.source.state.clone(),
            blocks: self.output,
        });
        Ok(Display {
            request: self.request,
            scene,
            source_primitives: self.source_primitives,
            display_primitives: self.display_primitives,
            aggregated: self.aggregated,
            full_source: self.full_source,
            _lease: self.lease,
            _directories: self.directories,
        })
    }
}

fn reduce_block(
    block: &Arc<PreparedBlock>,
    spec: &RenderSpec,
    serial: u64,
    budget: &Arc<clicksync_core::SharedByteBudget>,
) -> Result<Arc<PreparedBlock>, DisplayError> {
    // No work for sparse local views. Whole immutable blocks remain shared.
    let visible = block.instances.visible_count(block.origin, spec);
    let span = block.instances.pixel_span(spec);
    if visible < 64 || visible as f64 <= span.max(1.0) * 8.0 {
        return Ok(block.clone());
    }
    let _scratch = budget.try_reserve(block.instances.len().saturating_mul(256))?;
    let mut values = Vec::with_capacity(block.instances.len());
    let ox = block.origin.x.relative_to(spec.viewport.origin.x);
    // Consecutive pixel buckets retain source order, true first/last and
    // extrema. Original line runs are compressed only within one bucket;
    // disconnected endpoints are never joined across a segment boundary.
    let mut start = 0;
    while start < block.instances.len() {
        let first = block.instances[start];
        if first.kind == 2 || first.kind > 4 {
            values.push(first);
            start += 1;
            continue;
        }
        let x = |item: Instance| if item.kind == 3 { item.b[0] } else { item.a[0] };
        let bucket = |value: f32| {
            ((ox + value as f64) / spec.viewport.width * spec.width as f64).floor() as i64
        };
        let mut end = start + 1;
        while end < block.instances.len()
            && block.instances[end].kind == first.kind
            && bucket(x(block.instances[end])) == bucket(x(first))
            && (!matches!(first.kind, 1 | 4)
                || block.instances[end - 1].b == block.instances[end].a)
        {
            end += 1;
        }
        if end - start < 8 {
            values.extend_from_slice(&block.instances[start..end]);
        } else {
            let y = |i: usize| {
                if first.kind == 3 {
                    block.instances[i].b[1]
                } else {
                    block.instances[i].a[1]
                }
            };
            let mut keep = vec![
                start,
                end - 1,
                (start..end).min_by(|a, b| y(*a).total_cmp(&y(*b))).unwrap(),
                (start..end).max_by(|a, b| y(*a).total_cmp(&y(*b))).unwrap(),
            ];
            keep.sort_unstable();
            keep.dedup();
            if matches!(first.kind, 1 | 4) {
                let mut previous = first.a;
                for index in keep.into_iter().skip(1) {
                    let point = block.instances[index].a;
                    values.push(Instance {
                        a: previous,
                        b: point,
                        kind: first.kind,
                    });
                    previous = point;
                }
                values.push(Instance {
                    a: previous,
                    b: block.instances[end - 1].b,
                    kind: first.kind,
                });
            } else {
                values.extend(keep.into_iter().map(|i| block.instances[i]));
            }
        }
        start = end;
    }
    if values.len() >= block.instances.len() {
        return Ok(block.clone());
    }
    let mut key = block.key;
    key.kind |= 1 << 19;
    let instances = PreparedInstances::try_build(values.len(), Some(budget), |out| {
        out.extend_from_slice(&values)
    })?
    .with_stem_alpha(block.instances.stem_alpha(spec));
    Ok(Arc::new(PreparedBlock {
        key,
        content_version: serial,
        origin: block.origin,
        instances,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use clicksync_chart::{
        Coordinate, Point,
        gpu::{BlockKey, Viewport},
    };

    pub(super) fn spec() -> RenderSpec {
        RenderSpec::new(
            Viewport {
                origin: Point {
                    x: Coordinate::Integer(1_i64 << 54),
                    y: Coordinate::Integer(1_i64 << 54),
                },
                width: 1000.0,
                height: 1000.0,
            },
            100,
            100,
            1,
        )
    }
    pub(super) fn block(values: Vec<Instance>) -> Arc<PreparedBlock> {
        Arc::new(PreparedBlock {
            key: BlockKey {
                dataset: 1,
                generation: 1,
                parameters: 1,
                kind: 0,
                id: 0,
            },
            content_version: 1,
            origin: spec().viewport.origin,
            instances: values.into(),
        })
    }
    #[test]
    fn daily_and_fast_large_views_never_enable_approximation() {
        assert!(!needed(100_000, u64::MAX, 1, 100));
        assert!(!needed(100_001, u64::MAX, 1, 1));
        assert!(!needed(8_000_000, 800, 100, 2));
        assert!(needed(100_001, 801, 100, 2));
    }
    #[test]
    fn time_buckets_preserve_order_first_last_extrema_and_restore_sparse_storage() {
        let budget = clicksync_core::SharedByteBudget::new(LIMIT);
        let source = block(
            (0..1024)
                .map(|i| {
                    Instance::point(
                        i as f32 / 1024.0,
                        if i == 510 {
                            -99.0
                        } else if i == 511 {
                            99.0
                        } else {
                            0.0
                        },
                    )
                })
                .collect(),
        );
        let reduced = reduce_block(&source, &spec(), 2, &budget).unwrap();
        assert_eq!(reduced.instances.len(), 4);
        assert_eq!(reduced.instances[0], source.instances[0]);
        assert_eq!(reduced.instances[1], source.instances[510]);
        assert_eq!(reduced.instances[2], source.instances[511]);
        assert_eq!(reduced.instances[3], source.instances[1023]);
        let mut zoom = spec();
        zoom.viewport.width = 0.1;
        assert!(Arc::ptr_eq(
            &source,
            &reduce_block(&source, &zoom, 3, &budget).unwrap()
        ));
        drop(reduced);
        assert_eq!(budget.reserved_bytes(), 0);
    }
    #[test]
    fn disconnected_line_runs_never_acquire_a_bridge() {
        let budget = clicksync_core::SharedByteBudget::new(LIMIT);
        let source = block(
            (0..128)
                .map(|i| {
                    let base = if i < 64 { 0.0 } else { 100.0 };
                    Instance::line([i as f32 / 1024.0, base], [(i + 1) as f32 / 1024.0, base])
                })
                .collect(),
        );
        let reduced = reduce_block(&source, &spec(), 2, &budget).unwrap();
        assert!(reduced.instances.len() < source.instances.len());
        assert!(reduced.instances.iter().all(|i| i.a[1] == i.b[1]));
        assert_eq!(
            reduced.instances.first().unwrap().a,
            source.instances.first().unwrap().a
        );
        assert_eq!(
            reduced.instances.last().unwrap().b,
            source.instances.last().unwrap().b
        );
    }
    #[test]
    fn reduction_preserves_source_stem_ink_instead_of_amplifying_it() {
        let source = block(
            (0..1024)
                .map(|i| Instance::stem([i as f32 / 1024.0, 0.0], [i as f32 / 1024.0, 5.0]))
                .collect(),
        );
        let budget = clicksync_core::SharedByteBudget::new(LIMIT);
        let reduced = reduce_block(&source, &spec(), 2, &budget).unwrap();
        assert!(reduced.instances.len() < source.instances.len());
        assert_eq!(
            reduced.instances.stem_alpha(&spec()),
            source.instances.stem_alpha(&spec())
        );
    }
    #[test]
    fn spatial_cells_keep_occupancy_density_boundaries_and_native_pixel_phase() {
        let budget = clicksync_core::SharedByteBudget::new(LIMIT);
        let source = block(
            (0..1024)
                .map(|i| Instance::point(if i % 2 == 0 { 7.5 } else { 8.5 }, (i % 7) as f32))
                .collect(),
        );
        let mut view = spec();
        // Integer-domain origin subtraction must precede float conversion.
        view.viewport.origin.x = Coordinate::Integer((1_i64 << 54) - 2);
        let mut reducer = spatial::Spatial::new();
        reducer.collect(&source, &view, &budget).unwrap();
        while !reducer.prepare(&budget).unwrap() {}
        let reduced: Vec<_> = std::iter::from_fn(|| reducer.next().map(|(item, _)| item)).collect();
        assert!(reduced.len() < 20);
        let represented: f32 = reduced
            .iter()
            .map(|i| if i.kind == 5 { i.b[0] } else { 1.0 })
            .sum();
        assert_eq!(represented, 1024.0);
        let density_cells: std::collections::HashSet<_> = reduced
            .iter()
            .filter(|i| i.kind == 5)
            .map(|i| (f64::from(i.a[0]) / 10.0).floor() as i64)
            .collect();
        assert_eq!(density_cells.len(), 2);
        for x in [7.5, 8.5] {
            for y in [0.0, 6.0] {
                assert!(reduced.iter().any(|i| i.a == [x + 2.0, y]));
            }
        }
        assert_eq!(source.instances.len(), 1024);
        assert!(source.instances.iter().all(|i| i.kind == 0));
    }
    fn source() -> Arc<PreparedScene> {
        let mut session =
            clicksync_core::Session::default_with_metadata(Default::default()).unwrap();
        session.begin_collecting(100, true, false).unwrap();
        for i in 0..128 {
            session
                .append(clicksync_core::RawMouseRecord::new(
                    0,
                    0,
                    100 + i * 1250,
                    i + 1,
                    i + 1,
                    clicksync_core::RawMouseMovementMode::Relative,
                ))
                .unwrap();
        }
        session.pause();
        let snapshot = session.snapshot().unwrap();
        let mut engine = ChartEngine::new(
            ChartParameters::new(clicksync_chart::Metric::Trajectory),
            GEOMETRY_BLOCK,
        )
        .unwrap();
        engine
            .advance(clicksync_chart::FixedPrefix::new(
                clicksync_chart::DatasetId(1),
                &snapshot,
            ))
            .unwrap();
        Arc::new(PreparedScene::from_engine(&engine, PlotKind::Trajectory).unwrap())
    }
    #[test]
    fn resource_wait_recovers_and_last_reader_releases_outside_queue_lock() {
        let parent = clicksync_core::SharedByteBudget::new(2 * 1024 * 1024);
        let service = Service::new(
            parent.clone(),
            Arc::new((Mutex::new(Mailbox::default()), Condvar::new())),
            Arc::new(UpdateSignal::default()),
        );
        let handle = service.handle().unwrap();
        let source = source();
        let mut spec = spec();
        spec.viewport.origin = source.blocks[0].origin;
        let blocker = parent.try_reserve(parent.available_bytes()).unwrap();
        assert!(handle.choose(&source, true, &spec).is_none());
        let mut work = Work::default();
        service.step(&mut work);
        assert!(handle.failed());
        assert_eq!(handle.status(), DisplayStatus::ResourceWait);
        drop(blocker);
        for _ in 0..10 {
            service.step(&mut work);
        }
        let display = handle.choose(&source, true, &spec).unwrap();
        assert!(display.scene.validate().is_ok());
        assert!(display.aggregated);
        assert_eq!(display.source_primitives, 128);
        drop(handle);
        service.step(&mut work);
        assert!(parent.reserved_bytes() > 0);
        let gpu_block = display.scene.blocks[0].clone();
        drop(display);
        service.step(&mut work);
        assert!(parent.reserved_bytes() > 0);
        drop(gpu_block);
        service.step(&mut work);
        assert_eq!(parent.reserved_bytes(), 0);
    }
    #[test]
    fn replaced_viewport_and_epoch_never_publish_cancelled_work() {
        let service = Service::new(
            clicksync_core::SharedByteBudget::new(LIMIT),
            Arc::new((Mutex::new(Mailbox::default()), Condvar::new())),
            Arc::new(UpdateSignal::default()),
        );
        let handle = service.handle().unwrap();
        let source = source();
        let mut view = spec();
        view.viewport.origin = source.blocks[0].origin;
        handle.choose(&source, true, &view);
        let request = handle.state.lock().unwrap().pending.take().unwrap();
        let mut old = Build::new(request, service.budget.clone()).unwrap();
        view.device_epoch += 1;
        handle.choose(&source, true, &view);
        assert!(old.step().is_err());
        let mut work = Work::default();
        for _ in 0..10 {
            service.step(&mut work);
        }
        assert_eq!(
            handle
                .choose(&source, true, &view)
                .unwrap()
                .request
                .spec
                .device_epoch,
            2
        );
        handle.cancel();
        assert!(handle.state.lock().unwrap().pending.is_none());
    }

    #[test]
    fn cached_view_clears_intervening_failure_and_stale_admission_cannot_poison_target() {
        let parent = clicksync_core::SharedByteBudget::new(2 * 1024 * 1024);
        let service = Service::new(
            parent.clone(),
            Arc::new((Mutex::new(Mailbox::default()), Condvar::new())),
            Arc::new(UpdateSignal::default()),
        );
        let handle = service.handle().unwrap();
        let source = source();
        let mut original = spec();
        original.viewport.origin = source.blocks[0].origin;
        handle.choose(&source, true, &original);
        let mut work = Work::default();
        for _ in 0..10 { service.step(&mut work); }
        let cached = handle.choose(&source, true, &original).unwrap();
        handle.cancel();
        assert_eq!(handle.status(), DisplayStatus::Idle);
        assert!(Arc::ptr_eq(&cached, &handle.choose(&source, true, &original).unwrap()));
        assert_eq!(handle.status(), DisplayStatus::Ready);
        let blocker = parent.try_reserve(parent.available_bytes()).unwrap();
        let mut replacement = original.clone();
        replacement.viewport.width *= 0.5;
        handle.choose(&source, true, &replacement);
        let failed_request = handle.state.lock().unwrap().target.clone().unwrap();
        service.step(&mut work);
        assert_eq!(handle.status(), DisplayStatus::ResourceWait);
        assert!(Arc::ptr_eq(&cached, &handle.choose(&source, true, &original).unwrap()));
        assert_eq!(handle.status(), DisplayStatus::Ready);
        assert!(handle.failure().is_none());
        replacement.device_epoch += 1;
        handle.choose(&source, true, &replacement);
        service.fail(&handle.state, &failed_request, DisplayError::Resource("stale".into()));
        assert_eq!(handle.status(), DisplayStatus::Computing);
        assert!(handle.failure().is_none());
        drop(blocker);
    }

    #[test]
    fn complete_source_display_reuses_translation_but_not_scale_or_epoch() {
        let service = Service::new(
            clicksync_core::SharedByteBudget::new(LIMIT),
            Arc::new((Mutex::new(Mailbox::default()), Condvar::new())),
            Arc::new(UpdateSignal::default()),
        );
        let handle = service.handle().unwrap();
        let source = source();
        let mut view = spec();
        view.viewport.origin = source.blocks[0].origin;
        handle.choose(&source, true, &view);
        let mut work = Work::default();
        for _ in 0..16 {
            service.step(&mut work);
        }
        let original = handle.choose(&source, true, &view).unwrap();
        assert!(original.full_source);
        view.viewport.origin.x = shifted(view.viewport.origin.x, 10.0);
        let translated = handle.choose(&source, true, &view).unwrap();
        assert!(Arc::ptr_eq(&original, &translated));
        assert!(handle.state.lock().unwrap().pending.is_none());
        view.viewport.width /= 2.0;
        assert!(handle.choose(&source, true, &view).is_none());
        view.viewport.width *= 2.0;
        view.device_epoch += 1;
        assert!(handle.choose(&source, true, &view).is_none());
    }

    #[test]
    fn clipped_source_display_cannot_hide_newly_visible_points_during_pan() {
        let service = Service::new(
            clicksync_core::SharedByteBudget::new(LIMIT),
            Arc::new((Mutex::new(Mailbox::default()), Condvar::new())),
            Arc::new(UpdateSignal::default()),
        );
        let handle = service.handle().unwrap();
        let mut source = (*source()).clone();
        source.blocks = vec![block(vec![
            Instance::point(1.0, 1.0),
            Instance::point(2000.0, 1.0),
        ])];
        let source = Arc::new(source);
        let mut view = spec();
        handle.choose(&source, true, &view);
        let mut work = Work::default();
        for _ in 0..16 {
            service.step(&mut work);
        }
        let original = handle.choose(&source, true, &view).unwrap();
        assert!(!original.full_source);
        view.viewport.origin.x = shifted(view.viewport.origin.x, 1000.0);
        assert!(handle.choose(&source, true, &view).is_none());
    }

    #[test]
    fn sparse_spatial_view_restores_original_blocks_and_checks_late_cancellation() {
        let mut source = (*source()).clone();
        source.blocks = vec![block(vec![
            Instance::point(1.234567, 1.0),
            Instance::point(201.23457, 1.0),
        ])];
        let source = Arc::new(source);
        let budget = clicksync_core::SharedByteBudget::new(LIMIT);
        let request = Request {
            source: Arc::downgrade(&source),
            spatial: true,
            spec: spec(),
            serial: 1,
            cancel: Arc::new(AtomicBool::new(false)),
        };
        let mut build = Build::new(request.clone(), budget.clone()).unwrap();
        while !build.step().unwrap() {}
        let display = build.finish().unwrap();
        assert!(!display.aggregated);
        assert!(Arc::ptr_eq(&display.scene.blocks[0], &source.blocks[0]));
        let mut cancelled = Build::new(request.clone(), budget).unwrap();
        cancelled.block = source.blocks.len();
        request.cancel.store(true, Ordering::Release);
        assert!(cancelled.step().is_err());
    }

    #[test]
    fn invalid_display_is_not_resource_wait_and_manual_retry_is_explicit() {
        let budget = clicksync_core::SharedByteBudget::new(4 * 1024 * 1024);
        let service = Service::new(
            budget.clone(),
            Arc::new((Mutex::new(Mailbox::default()), Condvar::new())),
            Arc::new(UpdateSignal::default()),
        );
        let handle = service.handle().unwrap();
        let source = source();
        let mut view = spec();
        view.width = 0;
        let held = budget.try_reserve(2 * 1024 * 1024).unwrap();
        handle.choose(&source, true, &view);
        let mut work = Work::default();
        service.step(&mut work);
        assert_eq!(handle.status(), DisplayStatus::Failed);
        drop(held);
        for _ in 0..3 {
            service.step(&mut work);
        }
        assert_eq!(handle.status(), DisplayStatus::Failed);
        assert!(handle.state.lock().unwrap().pending.is_none());
        handle.retry();
        assert_eq!(handle.status(), DisplayStatus::Computing);
        service.step(&mut work);
        assert_eq!(handle.status(), DisplayStatus::Failed);
    }
}
