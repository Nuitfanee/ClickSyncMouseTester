//! CPU upload descriptions and bounded, thread-bound D3D11 resources.
mod instances;
pub use instances::PreparedInstances;
mod scene;
pub use scene::*;
mod layer_budget;
pub use layer_budget::{LayerBudget, LayerBudgetReport};

#[cfg(all(windows, feature = "resource-probe"))]
mod activity;
#[cfg(all(windows, feature = "resource-probe"))]
pub use activity::{RendererActivity, renderer_activity};

#[cfg(windows)]
mod renderer;
#[cfg(windows)]
pub use renderer::*;
