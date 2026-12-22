use std::fmt;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

#[derive(Debug, Eq, PartialEq)]
pub struct BudgetExceeded {
    pub requested_bytes: usize,
    pub available_bytes: usize,
    pub limit_bytes: usize,
}

impl fmt::Display for BudgetExceeded {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            formatter,
            "managed byte budget exceeded: requested {}, available {}, limit {}",
            self.requested_bytes, self.available_bytes, self.limit_bytes
        )
    }
}

impl std::error::Error for BudgetExceeded {}

#[derive(Debug)]
pub struct SharedByteBudget {
    limit_bytes: usize,
    reserved_bytes: AtomicUsize,
    parent: Option<Arc<SharedByteBudget>>,
    parent_headroom: AtomicUsize,
}

impl SharedByteBudget {
    pub fn new(limit_bytes: usize) -> Arc<Self> {
        Arc::new(Self {
            limit_bytes,
            reserved_bytes: AtomicUsize::new(0),
            parent: None,
            parent_headroom: AtomicUsize::new(0),
        })
    }

    /// A separately observable allocation class within the same hard budget.
    /// Every reservation owns both leases; creating a child allocates no payload.
    pub fn child(parent: Arc<Self>, limit_bytes: usize) -> Arc<Self> {
        Arc::new(Self {
            limit_bytes: limit_bytes.min(parent.limit_bytes()),
            reserved_bytes: AtomicUsize::new(0),
            parent: Some(parent),
            parent_headroom: AtomicUsize::new(0),
        })
    }

    /// Protect future parent allocations without eagerly reserving that memory.
    /// Existing readers keep their leases when this admission policy changes.
    pub fn set_parent_headroom(&self, bytes: usize) {
        self.parent_headroom.store(bytes, Ordering::Release);
    }

    pub fn limit_bytes(&self) -> usize {
        self.limit_bytes
    }

    pub fn reserved_bytes(&self) -> usize {
        self.reserved_bytes.load(Ordering::Acquire)
    }

    pub fn available_bytes(&self) -> usize {
        let local = self.limit_bytes.saturating_sub(self.reserved_bytes());
        self.parent.as_ref().map_or(local, |parent| {
            local.min(parent.available_bytes().saturating_sub(
                self.parent_headroom.load(Ordering::Acquire),
            ))
        })
    }

    pub fn try_reserve(
        self: &Arc<Self>,
        requested_bytes: usize,
    ) -> Result<BudgetReservation, BudgetExceeded> {
        self.try_reserve_leaving(requested_bytes, 0)
    }

    fn try_reserve_leaving(
        self: &Arc<Self>,
        requested_bytes: usize,
        headroom: usize,
    ) -> Result<BudgetReservation, BudgetExceeded> {
        if requested_bytes == 0 {
            return Ok(BudgetReservation {
                budget: Arc::clone(self),
                bytes: 0,
                parent: None,
            });
        }

        let limit = self.limit_bytes.saturating_sub(headroom);
        let mut current = self.reserved_bytes.load(Ordering::Acquire);
        loop {
            let Some(next) = current.checked_add(requested_bytes) else {
                return Err(BudgetExceeded {
                    requested_bytes,
                    available_bytes: 0,
                    limit_bytes: self.limit_bytes,
                });
            };
            if next > limit {
                return Err(BudgetExceeded {
                    requested_bytes,
                    available_bytes: limit.saturating_sub(current),
                    limit_bytes: self.limit_bytes,
                });
            }
            match self.reserved_bytes.compare_exchange_weak(
                current,
                next,
                Ordering::AcqRel,
                Ordering::Acquire,
            ) {
                Ok(_) => {
                    let mut reservation = BudgetReservation {
                        budget: Arc::clone(self),
                        bytes: requested_bytes,
                        parent: None,
                    };
                    if let Some(parent) = &self.parent {
                        // On failure, the local reservation rolls back before
                        // returning. The parent checks headroom in the same CAS
                        // as admission, not via a racy available-bytes check.
                        reservation.parent = Some(Box::new(parent.try_reserve_leaving(
                            requested_bytes,
                            self.parent_headroom.load(Ordering::Acquire).max(headroom),
                        )?));
                    }
                    return Ok(reservation);
                }
                Err(observed) => current = observed,
            }
        }
    }
}

#[derive(Debug)]
pub struct BudgetReservation {
    budget: Arc<SharedByteBudget>,
    bytes: usize,
    parent: Option<Box<BudgetReservation>>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn child_admission_preserves_capture_room_and_rolls_back_both_counters() {
        let root = SharedByteBudget::new(1024);
        let chart = SharedByteBudget::child(root.clone(), 1024);
        chart.set_parent_headroom(256);
        assert_eq!(root.reserved_bytes(), 0);
        let reader = chart.try_reserve(768).unwrap();
        assert_eq!(chart.available_bytes(), 0);
        assert!(chart.try_reserve(1).is_err());
        assert_eq!(chart.reserved_bytes(), 768);
        let capture = root.try_reserve(256).unwrap();
        assert_eq!(root.reserved_bytes(), 1024);
        drop(capture);
        chart.set_parent_headroom(0);
        let offline = chart.try_reserve(256).unwrap();
        drop(offline);
        drop(chart);
        assert_eq!(root.reserved_bytes(), 768);
        drop(reader);
        assert_eq!(root.reserved_bytes(), 0);
    }

    #[test]
    fn parent_rejection_does_not_leak_a_child_reservation() {
        let root = SharedByteBudget::new(1024);
        let chart = SharedByteBudget::child(root.clone(), 1024);
        let capture = root.try_reserve(1024).unwrap();
        assert!(chart.try_reserve(128).is_err());
        assert_eq!(chart.reserved_bytes(), 0);
        drop(capture);
        let reader = chart.try_reserve(128).unwrap();
        assert_eq!(root.reserved_bytes(), 128);
        drop(reader);
        assert_eq!(root.reserved_bytes(), 0);
    }

    #[test]
    fn releasing_temporary_capacity_updates_child_and_parent() {
        let root = SharedByteBudget::new(1024);
        let child = SharedByteBudget::child(root.clone(), 1024);
        let mut lease = child.try_reserve(900).unwrap();
        lease.shrink_to(48);
        assert_eq!(child.reserved_bytes(), 48);
        assert_eq!(root.reserved_bytes(), 48);
        drop(lease);
        assert_eq!(root.reserved_bytes(), 0);
    }
}

impl BudgetReservation {
    pub fn budget(&self) -> &Arc<SharedByteBudget> { &self.budget }
    pub fn bytes(&self) -> usize {
        self.bytes
    }

    /// Return temporary capacity after its backing allocations have been freed.
    /// This cannot grow a lease or invalidate any other reader's reservation.
    pub fn shrink_to(&mut self, bytes: usize) {
        assert!(bytes <= self.bytes);
        self.budget.reserved_bytes.fetch_sub(self.bytes - bytes, Ordering::AcqRel);
        self.bytes = bytes;
        if let Some(parent) = &mut self.parent { parent.shrink_to(bytes); }
    }
}

impl Drop for BudgetReservation {
    fn drop(&mut self) {
        if self.bytes != 0 {
            self.budget
                .reserved_bytes
                .fetch_sub(self.bytes, Ordering::AcqRel);
        }
    }
}
