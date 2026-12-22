//! Cooperative exact preparation. An unfinished scene/index is never published.
use super::*;
use clicksync_chart::{ChartState, gpu::PreparedBlock, query::hit::HitIndex};

struct Part {
    key: u32,
    state: ChartState,
    scene: PreparedScene,
    hit: HitIndex,
    styles: Option<AnalysisCache>,
    styled_count: usize,
    bounds: bounds::BoundsCache,
    origin: Option<clicksync_chart::Point>,
    next: usize,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chart::trial::tests::{prefix, request};

    fn cache(
        request: &ChartRequest,
        budget: &Arc<clicksync_core::SharedByteBudget>,
    ) -> EngineCache {
        let mut cache = EngineCache::default();
        for (key, snapshot) in &request.prefix.datasets {
            let mut engine = ChartEngine::new(request.parameters_for(*key), GEOMETRY_BLOCK)
                .unwrap()
                .with_budget(budget.clone());
            engine
                .advance(fixed(*key, snapshot, request.prefix.complete))
                .unwrap();
            cache.datasets.push((*key, engine, None, None));
        }
        cache
    }

    #[test]
    fn cooperative_scene_is_exact_and_keeps_readers_and_leases() {
        let budget = clicksync_core::SharedByteBudget::new(128 * 1024 * 1024);
        for kind in [
            PlotKind::Points,
            PlotKind::Lines,
            PlotKind::Trajectory,
            PlotKind::Stems,
        ] {
            let request = ChartRequest {
                kind,
                ..request(0, prefix(40_000), 1)
            };
            let mut cache = cache(&request, &budget);
            let directory = Arc::new(budget.try_reserve(64 * 1024).unwrap());
            let weak = Arc::downgrade(&directory);
            let mut task = Assembly::new(&request, &cache, vec![directory]).unwrap();
            assert!(!task.step(&cache, &AtomicBool::new(false)).unwrap());
            assert!(cache.datasets[0].2.is_none());
            while !task.step(&cache, &AtomicBool::new(false)).unwrap() {}
            task.finish(&mut cache).unwrap();
            assert!(Assembly::ready(&cache));
            let scene = cache.datasets[0].2.as_ref().unwrap().clone();
            let hit = cache.datasets[0].3.as_ref().unwrap().clone();
            let engine = &cache.datasets[0].1;
            let reference = PreparedScene::from_engine(engine, kind).unwrap();
            let reference_hit = HitIndex::try_prepare(engine.geometry().blocks(), None).unwrap();
            assert_eq!(scene.state, reference.state);
            for (actual, expected) in scene.blocks.iter().zip(&reference.blocks) {
                assert_eq!(actual.key, expected.key);
                assert_eq!(actual.origin, expected.origin);
                assert_eq!(&*actual.instances, &*expected.instances);
            }
            assert_eq!(scene.blocks.len(), reference.blocks.len());
            for point in [[0.0, 0.0], [1.0, -2.0], [30.0, 10.0]] {
                let origin = scene.blocks[0].origin;
                assert_eq!(
                    hit.nearest(origin, point, [1.0, 1.0]),
                    reference_hit.nearest(origin, point, [1.0, 1.0])
                );
            }
            let again = Assembly::new(&request, &cache, Vec::new()).unwrap();
            drop(again);
            assert!(weak.upgrade().is_some());
            drop(cache);
            assert!(weak.upgrade().is_none());
            assert!(
                budget.reserved_bytes() > 0,
                "retained payloads own their leases"
            );
            drop((scene, hit, reference, reference_hit));
            assert_eq!(budget.reserved_bytes(), 0);
        }
    }

    #[test]
    fn cancellation_releases_unpublished_allocations_and_replacement_is_rejected() {
        let budget = clicksync_core::SharedByteBudget::new(128 * 1024 * 1024);
        let request = request(0, prefix(40_000), 1);
        let mut cache = cache(&request, &budget);
        let before = budget.reserved_bytes();
        let lease = Arc::new(budget.try_reserve(64 * 1024).unwrap());
        let mut task = Assembly::new(&request, &cache, vec![lease]).unwrap();
        assert!(!task.step(&cache, &AtomicBool::new(false)).unwrap());
        assert!(task.step(&cache, &AtomicBool::new(true)).is_err());
        assert!(cache.datasets[0].2.is_none());
        let mut replacement = request.clone();
        replacement.source_version += 1;
        assert!(!task.matches(&replacement));
        drop(task);
        assert_eq!(budget.reserved_bytes(), before);
        let task = Assembly::new(&request, &cache, Vec::new()).unwrap();
        assert!(task.finish(&mut cache).is_err());
        assert!(cache.datasets[0].2.is_none());
    }
}

pub(super) struct Assembly {
    request: ChartRequest,
    parts: Vec<Part>,
    next: usize,
    // Admitted before allocating directories; transferred to cache/results.
    leases: Vec<Arc<clicksync_core::BudgetReservation>>,
}

impl Assembly {
    pub fn ready(cache: &EngineCache) -> bool {
        cache.datasets.iter().all(|(_, engine, scene, hit)| {
            scene.as_ref().is_some_and(|s| s.state == *engine.state()) && hit.is_some()
        })
    }

    pub fn new(
        request: &ChartRequest,
        cache: &EngineCache,
        leases: Vec<Arc<clicksync_core::BudgetReservation>>,
    ) -> Result<Self, String> {
        let mut parts = Vec::new();
        parts
            .try_reserve_exact(cache.datasets.len())
            .map_err(|e| e.to_string())?;
        for (key, engine, _, _) in &cache.datasets {
            let state = engine.state().clone();
            let count = engine.geometry().blocks().len();
            let mut blocks = Vec::new();
            blocks.try_reserve_exact(count).map_err(|e| e.to_string())?;
            let styles = request
                .analysis
                .as_ref()
                .filter(|analysis| {
                    analysis.range.is_none()
                        && request.kind != PlotKind::Trajectory
                        && (analysis.options.stems
                            || analysis.options.lines != (request.kind == PlotKind::Lines))
                })
                .map(|analysis| AnalysisCache {
                    identity: Some((
                        analysis.range,
                        analysis.options.lines,
                        analysis.options.stems,
                    )),
                    ..Default::default()
                });
            parts.push(Part {
                key: *key,
                scene: PreparedScene {
                    state: state.clone(),
                    blocks,
                },
                state,
                hit: HitIndex::try_with_capacity(count).map_err(|e| e.to_string())?,
                styles,
                styled_count: 0,
                bounds: Default::default(),
                origin: None,
                next: 0,
            });
        }
        Ok(Self {
            request: request.clone(),
            parts,
            next: 0,
            leases,
        })
    }

    pub fn matches(&self, request: &ChartRequest) -> bool {
        self.request.id == request.id
            && same_presentation(&self.request, request)
            && Arc::ptr_eq(&self.request.prefix, &request.prefix)
    }

    pub fn step(&mut self, cache: &EngineCache, cancelled: &AtomicBool) -> Result<bool, String> {
        let started = Instant::now();
        let mut blocks = 0;
        while self.next < self.parts.len() {
            if cancelled.load(Ordering::Acquire) {
                return Err("chart worker cancelled".into());
            }
            let part = &mut self.parts[self.next];
            let (_, engine, previous, previous_hit) = cache
                .datasets
                .iter()
                .find(|(key, _, _, _)| *key == part.key)
                .ok_or("assembly dataset replaced")?;
            if engine.state() != &part.state {
                return Err("assembly input changed".into());
            }
            if part.next == engine.geometry().blocks().len() {
                part.scene.validate().map_err(|e| e.to_string())?;
                self.next += 1;
                continue;
            }
            let source = &engine.geometry().blocks()[part.next];
            let prepared = PreparedBlock::from_geometry(
                source,
                &part.state,
                self.request.kind,
                previous
                    .as_ref()
                    .and_then(|scene| scene.blocks.get(part.next)),
            )
            .map_err(|e| e.to_string())?;
            part.hit
                .push_block(source.clone(), previous_hit.as_deref())
                .map_err(|e| e.to_string())?;
            let visible = if let Some(styles) = &mut part.styles {
                let pointer = Arc::as_ptr(source) as usize;
                let previous_style = cache
                    .analysis_scenes
                    .get(&part.key)
                    .filter(|old| old.identity == styles.identity)
                    .and_then(|old| old.blocks.get(&pointer));
                let cached = if let Some(old) = previous_style {
                    old.clone()
                } else {
                    let snapshot = &self
                        .request
                        .prefix
                        .datasets
                        .iter()
                        .find(|(key, _)| *key == part.key)
                        .unwrap()
                        .1;
                    prepare_analysis_block(
                        source,
                        snapshot,
                        &self.request,
                        self.request.analysis.as_ref().unwrap(),
                        &part.state,
                        false,
                        part.next,
                        part.styled_count,
                    )?
                };
                let visible = cached.prepared.clone();
                part.styled_count += usize::from(visible.is_some());
                styles.blocks.try_reserve(1).map_err(|e| e.to_string())?;
                styles.blocks.insert(pointer, cached);
                visible
            } else {
                Some(prepared.clone())
            };
            // Range-filtered scenes retain their existing complete-path bounds.
            if self
                .request
                .analysis
                .as_ref()
                .is_none_or(|a| a.range.is_none())
                && let Some(visible) = visible
            {
                let origin = *part.origin.get_or_insert(visible.origin);
                let previous_bounds = if needs_preview(&self.request) {
                    cache.preview_bounds.get(&part.key)
                } else {
                    cache.bounds.get(&part.key)
                };
                part.bounds
                    .prepare_block(origin, &visible, previous_bounds)?;
            }
            part.scene.blocks.push(prepared);
            part.next += 1;
            blocks += 1;
            if blocks >= 32 || started.elapsed() >= Duration::from_millis(2) {
                return Ok(false);
            }
        }
        Ok(true)
    }

    pub fn finish(self, cache: &mut EngineCache) -> Result<(), String> {
        // Validate every input before installing any part, including an empty one.
        if self.next != self.parts.len()
            || self.parts.iter().any(|part| {
                cache
                    .datasets
                    .iter()
                    .find(|(key, _, _, _)| *key == part.key)
                    .is_none_or(|(_, engine, _, _)| engine.state() != &part.state)
            })
        {
            return Err("incomplete or replaced chart assembly".into());
        }
        for part in self.parts {
            let (_, _, previous, hit) = cache
                .datasets
                .iter_mut()
                .find(|(key, _, _, _)| *key == part.key)
                .unwrap();
            *previous = Some(Arc::new(part.scene));
            *hit = Some(Arc::new(part.hit));
            if let Some(styles) = part.styles {
                cache.analysis_scenes.insert(part.key, styles);
            }
            if needs_preview(&self.request) {
                // A no-trend Base -> Geometry publication has identical pixels.
                // Both stage caches share prepared block metadata, not a rescan.
                if self.request.trend_metrics().next().is_none() {
                    cache.bounds.insert(part.key, part.bounds.clone());
                }
                cache.preview_bounds.insert(part.key, part.bounds);
            } else {
                cache.bounds.insert(part.key, part.bounds);
            }
        }
        cache.scene_leases = self.leases;
        Ok(())
    }
}

fn needs_preview(request: &ChartRequest) -> bool {
    request.trend_metrics().next().is_some()
        || (request.analysis.is_some() && request.prefix.phase != CapturePhase::Collecting)
}

struct TrendPart {
    key: (u32, clicksync_chart::Metric),
    tag: u32,
    scene: PreparedScene,
    tagged: Vec<Arc<PreparedBlock>>,
    next: usize,
}

struct TrendBounds {
    key: u32,
    base: Arc<PreparedScene>,
    origin: Option<clicksync_chart::Point>,
    next: usize,
    bounds: bounds::BoundsCache,
}

/// The derived lane has its own fixed-prefix preparation. Raw publication can
/// continue while this task yields; only the sole worker mutates trend engines.
pub(super) struct TrendAssembly {
    parts: Vec<TrendPart>,
    bounds: Vec<TrendBounds>,
    next: usize,
    base_next: usize,
    leases: Vec<Arc<clicksync_core::BudgetReservation>>,
}

impl TrendAssembly {
    pub fn new(
        base: &ChartResult,
        cache: &EngineCache,
        leases: Vec<Arc<clicksync_core::BudgetReservation>>,
    ) -> Result<Self, String> {
        let mut parts = Vec::new();
        let mut bounds = Vec::new();
        parts
            .try_reserve_exact(base.datasets.len() * base.request.trend_metrics().count())
            .map_err(|e| e.to_string())?;
        bounds
            .try_reserve_exact(base.datasets.len())
            .map_err(|e| e.to_string())?;
        for dataset in &base.datasets {
            bounds.push(TrendBounds {
                key: dataset.device_key,
                base: dataset.scene.clone(),
                origin: dataset.scene.blocks.first().map(|block| block.origin),
                next: 0,
                bounds: Default::default(),
            });
            for (side, metric) in base.request.trend_metrics().enumerate() {
                let key = (dataset.device_key, metric);
                let (_, cached) = cache
                    .trends
                    .iter()
                    .find(|(id, _)| *id == key)
                    .ok_or("missing trend assembly engine")?;
                let count = cached.engine.geometry().blocks().len();
                let mut blocks = Vec::new();
                let mut tagged = Vec::new();
                blocks.try_reserve_exact(count).map_err(|e| e.to_string())?;
                tagged.try_reserve_exact(count).map_err(|e| e.to_string())?;
                parts.push(TrendPart {
                    key,
                    tag: (1 << 17) | ((side as u32) << 16),
                    scene: PreparedScene {
                        state: cached.engine.state().clone(),
                        blocks,
                    },
                    tagged,
                    next: 0,
                });
            }
        }
        Ok(Self {
            parts,
            bounds,
            next: 0,
            base_next: 0,
            leases,
        })
    }

    pub fn step(&mut self, cache: &EngineCache, cancelled: &AtomicBool) -> Result<bool, String> {
        let started = Instant::now();
        let mut blocks = 0;
        while self.base_next < self.bounds.len() || self.next < self.parts.len() {
            if cancelled.load(Ordering::Acquire) {
                return Err("chart worker cancelled".into());
            }
            if self.base_next < self.bounds.len() {
                let part = &mut self.bounds[self.base_next];
                if part.next == part.base.blocks.len() {
                    self.base_next += 1;
                    continue;
                }
                let block = &part.base.blocks[part.next];
                let origin = *part.origin.get_or_insert(block.origin);
                part.bounds
                    .prepare_block(origin, block, cache.preview_bounds.get(&part.key))?;
                part.next += 1;
            } else {
                let part = &mut self.parts[self.next];
                let (_, cached) = cache
                    .trends
                    .iter()
                    .find(|(key, _)| *key == part.key)
                    .ok_or("trend assembly engine replaced")?;
                if cached.engine.state() != &part.scene.state {
                    return Err("trend assembly input changed".into());
                }
                if part.next == cached.engine.geometry().blocks().len() {
                    part.scene.validate().map_err(|e| e.to_string())?;
                    self.next += 1;
                    continue;
                }
                let geometry = &cached.engine.geometry().blocks()[part.next];
                let block = PreparedBlock::from_geometry(
                    geometry,
                    &part.scene.state,
                    PlotKind::Lines,
                    cached
                        .scene
                        .as_ref()
                        .and_then(|scene| scene.blocks.get(part.next)),
                )
                .map_err(|e| e.to_string())?;
                let mut key = block.key;
                key.kind |= part.tag;
                let tagged = cached
                    .tagged
                    .get(part.next)
                    .filter(|old| {
                        old.key == key
                            && old.content_version == block.content_version
                            && old.origin == block.origin
                    })
                    .cloned()
                    .unwrap_or_else(|| {
                        let mut copy = (*block).clone();
                        copy.key = key;
                        Arc::new(copy)
                    });
                let bounds = self
                    .bounds
                    .iter_mut()
                    .find(|b| b.key == part.key.0)
                    .unwrap();
                let origin = *bounds.origin.get_or_insert(tagged.origin);
                bounds
                    .bounds
                    .prepare_block(origin, &tagged, cache.bounds.get(&part.key.0))?;
                part.scene.blocks.push(block);
                part.tagged.push(tagged);
                part.next += 1;
            }
            blocks += 1;
            if blocks >= 32 || started.elapsed() >= Duration::from_millis(2) {
                return Ok(false);
            }
        }
        Ok(true)
    }

    pub fn finish(
        self,
        cache: &mut EngineCache,
    ) -> Result<Vec<Arc<clicksync_core::BudgetReservation>>, String> {
        if self.next != self.parts.len()
            || self.base_next != self.bounds.len()
            || self.parts.iter().any(|part| {
                cache
                    .trends
                    .iter()
                    .find(|(id, _)| *id == part.key)
                    .is_none_or(|(_, cached)| cached.engine.state() != &part.scene.state)
            })
        {
            return Err("incomplete or replaced trend assembly".into());
        }
        for part in self.parts {
            let (_, cached) = cache
                .trends
                .iter_mut()
                .find(|(key, _)| *key == part.key)
                .unwrap();
            cached.scene = Some(part.scene);
            cached.tagged = part.tagged;
        }
        for part in self.bounds {
            cache.bounds.insert(part.key, part.bounds);
        }
        cache.trend_leases = self.leases.clone();
        Ok(self.leases)
    }
}
