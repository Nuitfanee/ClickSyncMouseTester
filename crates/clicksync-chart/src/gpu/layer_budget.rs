//! Texture bytes stay charged until the final compositor or renderer lease drops.
use super::GpuError;
use serde::Serialize;
use std::{cell::Cell, rc::Rc};

#[derive(Clone)]
pub struct LayerBudget(Rc<State>);

impl Default for LayerBudget {
    fn default() -> Self {
        Self::new(super::ResourceLimits::default().layer_bytes)
    }
}

struct State {
    limit: usize,
    used: Cell<usize>,
    peak: Cell<usize>,
}

#[derive(Clone, Copy, Debug, Serialize)]
pub struct LayerBudgetReport {
    pub limit: usize,
    pub used: usize,
    pub peak: usize,
}

impl LayerBudget {
    pub fn new(limit: usize) -> Self {
        Self(Rc::new(State {
            limit,
            used: Cell::new(0),
            peak: Cell::new(0),
        }))
    }

    pub fn report(&self) -> LayerBudgetReport {
        LayerBudgetReport {
            limit: self.0.limit,
            used: self.0.used.get(),
            peak: self.0.peak.get(),
        }
    }

    pub(super) fn reserve(&self, bytes: usize) -> Result<LayerLease, GpuError> {
        if bytes > self.0.limit {
            return Err(GpuError::LayerCapacity);
        }
        let used = self
            .0
            .used
            .get()
            .checked_add(bytes)
            .ok_or(GpuError::ResourceBusy)?;
        if used > self.0.limit {
            return Err(GpuError::ResourceBusy);
        }
        self.0.used.set(used);
        self.0.peak.set(self.0.peak.get().max(used));
        Ok(LayerLease {
            budget: self.clone(),
            bytes,
        })
    }
}

pub(super) struct LayerLease {
    budget: LayerBudget,
    bytes: usize,
}

impl Drop for LayerLease {
    fn drop(&mut self) {
        self.budget
            .0
            .used
            .set(self.budget.0.used.get() - self.bytes);
    }
}

pub(super) fn texture_bytes(width: u32, height: u32) -> Result<usize, GpuError> {
    (width as usize)
        .checked_mul(height as usize)
        .and_then(|pixels| pixels.checked_mul(4))
        .ok_or(GpuError::LayerCapacity)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shared_lease_outlives_its_original_owner_and_returns_exact_bytes() {
        let budget = LayerBudget::new(128);
        let retained = Rc::new(budget.reserve(96).unwrap());
        let compositor = retained.clone();
        drop(retained);
        assert_eq!(budget.report().used, 96);
        assert!(matches!(budget.reserve(64), Err(GpuError::ResourceBusy)));
        let other = budget.reserve(32).unwrap();
        assert_eq!(budget.report().peak, 128);
        drop(compositor);
        assert_eq!(budget.report().used, 32);
        drop(other);
        assert_eq!(budget.report().used, 0);
        assert!(matches!(budget.reserve(129), Err(GpuError::LayerCapacity)));
        assert_eq!(budget.report().used, 0);
    }

    #[test]
    fn failed_creation_and_overflow_leave_the_budget_unchanged() {
        let budget = LayerBudget::new(64);
        let create = || -> Result<(), GpuError> {
            let _lease = budget.reserve(texture_bytes(4, 4)?)?;
            Err(GpuError::InvalidScene)
        };
        assert!(create().is_err());
        assert_eq!(budget.report().used, 0);
        assert!(texture_bytes(u32::MAX, u32::MAX).is_err());
        assert_eq!(texture_bytes(13, 7).unwrap(), 364);
    }
}
