use super::ReportMarkBadge;
use std::cell::Cell;

/// One directory for the workspace, shared by every plotted dataset. Source order serves
/// picking; number order serves the strip/list. A visibility toggle does not replace either.
#[derive(Clone, Default)]
pub(crate) struct ReportBadges {
    by_source: Vec<(ReportMarkBadge, Cell<bool>)>,
    by_number: Vec<usize>,
    visible_count: Cell<usize>,
    revision: Cell<u64>,
}

impl ReportBadges {
    pub(crate) fn from_source_order(iter: impl Iterator<Item = (ReportMarkBadge, bool)>) -> Self {
        let by_source: Vec<_> = iter.map(|(badge, visible)| {
            (badge, Cell::new(visible))
        }).collect();
        let visible_count = Cell::new(by_source.iter().filter(|(_, shown)| shown.get()).count());
        let mut by_number: Vec<_> = (0..by_source.len()).collect();
        by_number.sort_unstable_by_key(|&i| by_source[i].0.number);
        Self { by_source, by_number, visible_count, revision: Cell::new(0) }
    }

    pub(crate) fn entries(&self) -> usize { self.by_source.len() }
    pub(crate) fn in_number_order(&self) -> impl Iterator<Item = usize> + '_ {
        self.by_number.iter().copied()
    }
    pub(crate) fn len(&self) -> usize { self.visible_count.get() }
    pub(crate) fn is_empty(&self) -> bool { self.len() == 0 }
    pub(crate) fn revision(&self) -> u64 { self.revision.get() }

    pub(crate) fn entry(&self, row: usize) -> Option<(ReportMarkBadge, bool)> {
        let (badge, shown) = &self.by_source[*self.by_number.get(row)?];
        Some((*badge, shown.get()))
    }

    pub(crate) fn lower_bound(&self, number: usize) -> usize {
        self.by_number.partition_point(|&i| self.by_source[i].0.number < number)
    }

    pub(crate) fn row(&self, number: usize) -> Option<usize> {
        let row = self.lower_bound(number);
        self.entry(row).filter(|(badge, _)| badge.number == number).map(|_| row)
    }

    pub(super) fn badge(&self, key: u32, index: usize) -> Option<(ReportMarkBadge, bool)> {
        let i = self.by_source.binary_search_by_key(&(key, index), |(b, _)| (b.key, b.index)).ok()?;
        let (badge, shown) = &self.by_source[i];
        Some((*badge, shown.get()))
    }

    pub(crate) fn number(&self, key: u32, index: usize) -> Option<usize> {
        self.badge(key, index).map(|(badge, _)| badge.number)
    }

    #[cfg(test)]
    pub(crate) fn lookup(&self, key: u32, index: usize) -> Option<(usize, bool)> {
        self.badge(key, index).map(|(badge, shown)| (badge.number, shown))
    }

    pub(crate) fn dataset(&self, key: u32) -> impl Iterator<Item = (usize, ReportMarkBadge)> + '_ {
        let start = self.by_source.partition_point(|(b, _)| b.key < key);
        self.by_source[start..].iter().take_while(move |(b, _)| b.key == key)
            .enumerate().map(move |(i, (b, _))| (start + i, *b))
    }

    pub(crate) fn shown(&self, slot: usize) -> bool { self.by_source[slot].1.get() }

    pub(crate) fn set_visible(&self, row: usize, visible: bool) {
        let (_, shown) = &self.by_source[self.by_number[row]];
        if shown.replace(visible) == visible { return; }
        let count = self.visible_count.get();
        self.visible_count.set(if visible { count + 1 } else { count - 1 });
        self.revision.set(self.revision.get().wrapping_add(1));
    }

    pub(crate) fn set_all_visible(&self, visible: bool) {
        let count = if visible { self.entries() } else { 0 };
        if self.visible_count.replace(count) == count { return; }
        for (_, shown) in &self.by_source { shown.set(visible); }
        self.revision.set(self.revision.get().wrapping_add(1));
    }

    #[cfg(any(test, feature = "ui-restoration-probe"))]
    pub(crate) fn iter(&self) -> impl Iterator<Item = ReportMarkBadge> + '_ {
        self.by_number.iter().filter_map(|&i| self.shown(i).then_some(self.by_source[i].0))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn badge(number: usize, key: u32, index: usize) -> ReportMarkBadge {
        ReportMarkBadge { number, key, index, trajectory_gap: false }
    }

    #[test]
    fn shared_badges_keep_source_and_number_lookups_in_sync_with_visibility() {
        let badges = ReportBadges::from_source_order([
            (badge(4, 1, 2), true),
            (badge(2, 1, 8), false),
            (badge(3, 2, 1), true),
        ].into_iter());

        assert_eq!(badges.lookup(1, 8), Some((2, false)));
        assert_eq!(badges.number(1, 8), Some(2), "hidden marks keep their number");
        assert_eq!(badges.number(2, 8), None);
        assert_eq!(badges.row(4), Some(2));
        assert_eq!(badges.dataset(1).map(|(_, mark)| mark.number).collect::<Vec<_>>(), [4, 2]);
        assert_eq!(badges.len(), 2);
        assert_eq!(badges.iter().map(|mark| mark.number).collect::<Vec<_>>(), [3, 4]);

        let revision = badges.revision();
        badges.set_visible(badges.row(2).unwrap(), true);
        assert_eq!(badges.lookup(1, 8), Some((2, true)));
        assert_eq!(badges.len(), 3);
        assert_eq!(badges.revision(), revision + 1);

        badges.set_all_visible(false);
        assert_eq!(badges.len(), 0);
        assert_eq!(badges.iter().count(), 0);
        let revision = badges.revision();
        badges.set_all_visible(false);
        assert_eq!(badges.revision(), revision);
        badges.set_all_visible(true);
        assert_eq!(badges.len(), 3);
        assert_eq!(badges.iter().count(), 3);
    }
}
