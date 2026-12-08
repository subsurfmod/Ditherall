//! Procedural Electronic Material Synthesis Engine (EM-01..EM-24).
//!
//! Modular scene-linear HDR material synthesis combining aspect-correct SDF/mask geometry,
//! independent FG/BG multi-carrier spectral color fields, native sparse Gabor convolution noise,
//! adaptive cyclic/linear stochastic quantization, ordered chromatic silhouettes, bandlimited
//! Raster Weave & dynamic moiré, inverse phase-field and forward swept-segment emissive Raster
//! Deflection, distributed analog circuit stages (slew, ringing, overdrive), shared HDR Glare
//! (`crate::glare::fx_glare_v3_f32`), virtual display/sensor homography rescan, terminal scan
//! collapse, and optional deterministic optical feedback.

pub mod gpu;
pub mod noise;
pub mod operators;
pub mod presets;
pub mod render;
pub mod settings;

#[cfg(test)]
mod tests;

pub use presets::{
    builtin_electronic_material_presets, create_electronic_material_composition,
    electronic_material_preset_by_id, PRESET_SEAMLESS_ORB_ID, PRESET_SPECTRAL_ORB_ID,
};
pub use render::{
    render_electronic_material_f32, render_electronic_material_rgba8, ElectronicMaterialFeedbackState,
    ElectronicMaterialTelemetry,
};
pub use settings::{
    ElectronicMaterialSettings, MaterialMode, OutputProbe, QualityTier, ShapeKind,
};
