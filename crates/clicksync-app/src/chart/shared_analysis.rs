//! On-demand exact elementary prefixes, shared by this ChartWorker's panes.
//! No prewarming or small-data algorithm fork; window/filter engines remain owned.
use super::*;

const RETAINED_LIMIT: usize = 256 * 1024 * 1024;
const ENTRY_LIMIT: usize = 12;

struct Entry {
    source: u64,
    generation: u64,
    key: u32,
    snapshot: std::sync::Weak<SessionSnapshot>,
    engine: ChartEngine,
    bytes: usize,
}

#[derive(Default)]
pub(super) struct SharedAnalysis {
    entries: std::collections::VecDeque<Entry>,
    bytes: usize,
}

impl SharedAnalysis {
    pub fn clear(&mut self) {
        self.entries.clear();
        self.bytes = 0;
    }

    pub fn find(
        &mut self,
        request: &ChartRequest,
        key: u32,
        snapshot: &Arc<SessionSnapshot>,
        parameters: &ChartParameters,
    ) -> Option<ChartEngine> {
        let index = self.entries.iter().position(|entry| {
            entry.source == request.source_version
                && entry.generation == request.prefix.generation
                && entry.key == key
                && entry.engine.parameters() == parameters
                && entry.engine.state().data_version
                    == Some(fixed(key, snapshot, request.prefix.complete).version())
                && entry
                    .snapshot
                    .upgrade()
                    .is_some_and(|old| Arc::ptr_eq(&old, snapshot))
        })?;
        let entry = self.entries.remove(index)?;
        let shared = entry.engine.share_direct_prefix();
        self.entries.push_front(entry);
        shared
    }

    pub fn remember(&mut self, request: &ChartRequest, cache: &EngineCache) {
        self.entries.retain(|entry| {
            entry.source == request.source_version
                && entry.generation == request.prefix.generation
                && entry.snapshot.strong_count() != 0
        });
        self.bytes = self.entries.iter().map(|entry| entry.bytes).sum();
        for (key, engine) in cache
            .datasets
            .iter()
            .map(|(key, engine, _, _)| (key, engine))
            .chain(
                cache
                    .secondary
                    .iter()
                    .map(|(key, cached)| (key, &cached.engine)),
            )
        {
            let Some((_, snapshot)) = request.prefix.datasets.iter().find(|(id, _)| id == key)
            else {
                continue;
            };
            if engine.state().processed_end != snapshot.event_count() {
                continue;
            }
            // Base and Complete frequently publish the same elementary prefix.
            // Do not walk every block or clone its directory again for metadata.
            if self.entries.iter().any(|entry| {
                entry.key == *key
                    && entry.engine.parameters() == engine.parameters()
                    && entry.engine.state().data_version == engine.state().data_version
                    && entry.engine.state().finished == engine.state().finished
                    && entry
                        .snapshot
                        .upgrade()
                        .is_some_and(|old| Arc::ptr_eq(&old, snapshot))
            }) {
                continue;
            }
            let bytes = engine
                .geometry()
                .blocks()
                .iter()
                .map(|block| {
                    block.samples.capacity() * std::mem::size_of::<clicksync_chart::Sample>()
                        + block.relative_points.capacity() * 16
                        + std::mem::size_of::<clicksync_chart::GeometryBlock>()
                })
                .sum::<usize>();
            if bytes > RETAINED_LIMIT {
                continue;
            }
            let Some(shared) = engine.share_direct_prefix() else {
                continue;
            };
            self.entries.retain(|entry| {
                !(entry.key == *key && entry.engine.parameters() == engine.parameters())
            });
            self.bytes = self.entries.iter().map(|entry| entry.bytes).sum::<usize>() + bytes;
            self.entries.push_front(Entry {
                source: request.source_version,
                generation: request.prefix.generation,
                key: *key,
                snapshot: Arc::downgrade(snapshot),
                engine: shared,
                bytes,
            });
            while self.bytes > RETAINED_LIMIT || self.entries.len() > ENTRY_LIMIT {
                if let Some(old) = self.entries.pop_back() {
                    self.bytes -= old.bytes;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unchanged_publication_keeps_shared_directory_and_identity_is_exact() {
        let request =
            super::super::trial::tests::request(0, super::super::trial::tests::prefix(4096), 1);
        let snapshot = &request.prefix.datasets[0].1;
        let budget = clicksync_core::SharedByteBudget::new(16 * 1024 * 1024);
        let mut engine = ChartEngine::new(request.parameters_for(1), GEOMETRY_BLOCK)
            .unwrap()
            .with_budget(budget.clone());
        engine.advance(fixed(1, snapshot, true)).unwrap();
        let mut cache = EngineCache::default();
        cache.datasets.push((1, engine, None, None));
        let mut shared = SharedAnalysis::default();
        shared.remember(&request, &cache);
        let directory = shared.entries[0].engine.geometry().blocks().as_ptr();
        let bytes = shared.bytes;
        cache.datasets[0]
            .1
            .advance(fixed(1, snapshot, true))
            .unwrap();
        shared.remember(&request, &cache);
        assert_eq!(shared.entries.len(), 1);
        assert_eq!(shared.bytes, bytes);
        assert_eq!(
            shared.entries[0].engine.geometry().blocks().as_ptr(),
            directory
        );
        assert!(
            shared
                .find(&request, 1, snapshot, &request.parameters_for(1))
                .is_some()
        );
        let mut changed = request.clone();
        changed.source_version += 1;
        assert!(
            shared
                .find(&changed, 1, snapshot, &request.parameters_for(1))
                .is_none()
        );
        changed = request.clone();
        changed.prefix = Arc::new(SessionPrefix {
            generation: 2,
            ..(*request.prefix).clone()
        });
        assert!(
            shared
                .find(&changed, 1, snapshot, &request.parameters_for(1))
                .is_none()
        );
        changed.prefix = Arc::new(SessionPrefix {
            complete: false,
            ..(*request.prefix).clone()
        });
        assert!(
            shared
                .find(&changed, 1, snapshot, &request.parameters_for(1))
                .is_none()
        );
        let mut parameters = request.parameters_for(1);
        parameters.cpi = Some(1600.0);
        assert!(shared.find(&request, 1, snapshot, &parameters).is_none());
        let other = super::super::trial::tests::prefix(4096);
        assert!(
            shared
                .find(
                    &request,
                    1,
                    &other.datasets[0].1,
                    &request.parameters_for(1)
                )
                .is_none()
        );
        assert!(
            shared
                .find(&request, 2, snapshot, &request.parameters_for(1))
                .is_none()
        );
        let reader = shared
            .find(&request, 1, snapshot, &request.parameters_for(1))
            .unwrap();
        drop(cache);
        shared.clear();
        assert!(budget.reserved_bytes() > 0);
        drop(reader);
        assert_eq!(budget.reserved_bytes(), 0);
    }
}
