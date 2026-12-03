use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Algorithm {
    // --- Krita Core & Ordered / Matrix ---
    None,
    KritaBlueNoise64,
    BlueNoiseTemporal,
    Bayer2,
    Bayer4,
    Bayer8,
    Bayer16,
    ClusteredDot4,
    ClusteredDot8,
    DiagonalOrdered4,
    HorizontalLines4,
    VerticalLines4,
    Crosshatch8,
    InterleavedGradientNoise,
    CustomPattern,

    // --- Error Diffusion ---
    FloydSteinberg,
    FalseFloydSteinberg,
    JarvisJudiceNinke,
    Stucki,
    Atkinson,
    Burkes,
    Sierra,
    SierraTwoRow,
    SierraLite,
    StevensonArce,
    Fan,
    ShiauFan4,
    ShiauFan5,
    Ostromoukhov,
    ZhouFang,
    StochasticErrorDiffusion,

    // --- Space-Filling, Stochastic, Print & Mosaic ---
    RiemersmaHilbert,
    WhiteNoise,
    HalftoneDot,
    CmykHalftone,
    KnuthDotDiffusion,
    Patterning2x2,
    Patterning3x3,
    AsciiMosaic,

    // --- Signal, Analog, Generative & Temporal Modes ---
    ModulationWave,
    RuttEtraScanline,
    ChromaLumaDelay,
    FmAmWaveform,
    LineEngraving,
    VoronoiStipple,
    PixelSort,
    JpegDctBlocks,
    BitPlaneXor,
    ReactionDiffusion,
    DatamoshSmear,
    SlitScanTime,
}

#[derive(Debug, Clone, Serialize)]
pub struct AlgorithmInfo {
    pub id: &'static str,
    pub name: &'static str,
    pub category: &'static str,
    pub description: &'static str,
    pub supports_serpentine: bool,
    pub supports_error_strength: bool,
    pub supports_halftone: bool,
    pub supports_krita_mode: bool,
}

impl Algorithm {
    pub const ALL: &'static [Algorithm] = &[
        Algorithm::KritaBlueNoise64,
        Algorithm::BlueNoiseTemporal,
        Algorithm::Bayer2,
        Algorithm::Bayer4,
        Algorithm::Bayer8,
        Algorithm::Bayer16,
        Algorithm::ClusteredDot4,
        Algorithm::ClusteredDot8,
        Algorithm::DiagonalOrdered4,
        Algorithm::HorizontalLines4,
        Algorithm::VerticalLines4,
        Algorithm::Crosshatch8,
        Algorithm::InterleavedGradientNoise,
        Algorithm::CustomPattern,
        Algorithm::None,
        Algorithm::FloydSteinberg,
        Algorithm::FalseFloydSteinberg,
        Algorithm::JarvisJudiceNinke,
        Algorithm::Stucki,
        Algorithm::Atkinson,
        Algorithm::Burkes,
        Algorithm::Sierra,
        Algorithm::SierraTwoRow,
        Algorithm::SierraLite,
        Algorithm::StevensonArce,
        Algorithm::Fan,
        Algorithm::ShiauFan4,
        Algorithm::ShiauFan5,
        Algorithm::Ostromoukhov,
        Algorithm::ZhouFang,
        Algorithm::StochasticErrorDiffusion,
        Algorithm::RiemersmaHilbert,
        Algorithm::WhiteNoise,
        Algorithm::HalftoneDot,
        Algorithm::CmykHalftone,
        Algorithm::KnuthDotDiffusion,
        Algorithm::Patterning2x2,
        Algorithm::Patterning3x3,
        Algorithm::AsciiMosaic,
        Algorithm::ModulationWave,
        Algorithm::RuttEtraScanline,
        Algorithm::ChromaLumaDelay,
        Algorithm::FmAmWaveform,
        Algorithm::LineEngraving,
        Algorithm::VoronoiStipple,
        Algorithm::PixelSort,
        Algorithm::JpegDctBlocks,
        Algorithm::BitPlaneXor,
        Algorithm::ReactionDiffusion,
        Algorithm::DatamoshSmear,
        Algorithm::SlitScanTime,
    ];

    pub fn info(&self) -> AlgorithmInfo {
        use Algorithm::*;
        match self {
            None => AlgorithmInfo {
                id: "None",
                name: "None (Nearest Quantize)",
                category: "Ordered",
                description: "Direct nearest-color quantization without dithering",
                supports_serpentine: false,
                supports_error_strength: false,
                supports_halftone: false,
                supports_krita_mode: false,
            },
            KritaBlueNoise64 => AlgorithmInfo {
                id: "KritaBlueNoise64",
                name: "Blue Noise 64x64",
                category: "Ordered",
                description: "64x64 void-and-cluster blue noise threshold mask",
                supports_serpentine: false,
                supports_error_strength: false,
                supports_halftone: false,
                supports_krita_mode: true,
            },
            BlueNoiseTemporal => AlgorithmInfo {
                id: "BlueNoiseTemporal",
                name: "Blue Noise Temporal (R2)",
                category: "Ordered",
                description: "64x64 blue noise with Golden-Ratio per-frame offset for video",
                supports_serpentine: false,
                supports_error_strength: false,
                supports_halftone: false,
                supports_krita_mode: true,
            },
            Bayer2 => AlgorithmInfo {
                id: "Bayer2",
                name: "Bayer 2x2",
                category: "Ordered",
                description: "Classic 2x2 ordered threshold matrix",
                supports_serpentine: false,
                supports_error_strength: false,
                supports_halftone: false,
                supports_krita_mode: true,
            },
            Bayer4 => AlgorithmInfo {
                id: "Bayer4",
                name: "Bayer 4x4",
                category: "Ordered",
                description: "Classic 4x4 ordered threshold matrix",
                supports_serpentine: false,
                supports_error_strength: false,
                supports_halftone: false,
                supports_krita_mode: true,
            },
            Bayer8 => AlgorithmInfo {
                id: "Bayer8",
                name: "Bayer 8x8",
                category: "Ordered",
                description: "Smooth 8x8 ordered threshold matrix",
                supports_serpentine: false,
                supports_error_strength: false,
                supports_halftone: false,
                supports_krita_mode: true,
            },
            Bayer16 => AlgorithmInfo {
                id: "Bayer16",
                name: "Bayer 16x16",
                category: "Ordered",
                description: "High-precision 16x16 recursive ordered threshold matrix",
                supports_serpentine: false,
                supports_error_strength: false,
                supports_halftone: false,
                supports_krita_mode: true,
            },
            ClusteredDot4 => AlgorithmInfo {
                id: "ClusteredDot4",
                name: "Clustered Dot 4x4",
                category: "Ordered",
                description: "Print-style 4x4 clustered dot halftone ordered matrix",
                supports_serpentine: false,
                supports_error_strength: false,
                supports_halftone: false,
                supports_krita_mode: true,
            },
            ClusteredDot8 => AlgorithmInfo {
                id: "ClusteredDot8",
                name: "Clustered Dot 8x8",
                category: "Ordered",
                description: "Newsprint 8x8 clustered dot halftone ordered matrix",
                supports_serpentine: false,
                supports_error_strength: false,
                supports_halftone: false,
                supports_krita_mode: true,
            },
            DiagonalOrdered4 => AlgorithmInfo {
                id: "DiagonalOrdered4",
                name: "Diagonal Ordered 4x4",
                category: "Ordered",
                description: "45-degree diagonal hatching threshold matrix",
                supports_serpentine: false,
                supports_error_strength: false,
                supports_halftone: false,
                supports_krita_mode: true,
            },
            HorizontalLines4 => AlgorithmInfo {
                id: "HorizontalLines4",
                name: "Horizontal Lines 4x4",
                category: "Ordered",
                description: "Horizontal scanline threshold matrix",
                supports_serpentine: false,
                supports_error_strength: false,
                supports_halftone: false,
                supports_krita_mode: true,
            },
            VerticalLines4 => AlgorithmInfo {
                id: "VerticalLines4",
                name: "Vertical Lines 4x4",
                category: "Ordered",
                description: "Vertical engraving-line threshold matrix",
                supports_serpentine: false,
                supports_error_strength: false,
                supports_halftone: false,
                supports_krita_mode: true,
            },
            Crosshatch8 => AlgorithmInfo {
                id: "Crosshatch8",
                name: "Crosshatch 8x8",
                category: "Ordered",
                description: "Pen-and-ink 8x8 crosshatching threshold matrix",
                supports_serpentine: false,
                supports_error_strength: false,
                supports_halftone: false,
                supports_krita_mode: true,
            },
            InterleavedGradientNoise => AlgorithmInfo {
                id: "InterleavedGradientNoise",
                name: "Interleaved Gradient Noise",
                category: "Ordered",
                description: "Jorge Jimenez shader IGN - fast blue-noise-like pattern",
                supports_serpentine: false,
                supports_error_strength: false,
                supports_halftone: false,
                supports_krita_mode: true,
            },
            CustomPattern => AlgorithmInfo {
                id: "CustomPattern",
                name: "Custom Pattern Tile",
                category: "Ordered",
                description: "Custom image tile threshold map",
                supports_serpentine: false,
                supports_error_strength: false,
                supports_halftone: false,
                supports_krita_mode: true,
            },
            FloydSteinberg => AlgorithmInfo {
                id: "FloydSteinberg",
                name: "Floyd-Steinberg",
                category: "Diffusion",
                description: "Classic 4-neighbor error diffusion (7,3,5,1 / 16)",
                supports_serpentine: true,
                supports_error_strength: true,
                supports_halftone: false,
                supports_krita_mode: false,
            },
            FalseFloydSteinberg => AlgorithmInfo {
                id: "FalseFloydSteinberg",
                name: "False Floyd-Steinberg",
                category: "Diffusion",
                description: "Fast 3-neighbor error diffusion (3,3,2 / 8)",
                supports_serpentine: true,
                supports_error_strength: true,
                supports_halftone: false,
                supports_krita_mode: false,
            },
            JarvisJudiceNinke => AlgorithmInfo {
                id: "JarvisJudiceNinke",
                name: "Jarvis-Judice-Ninke",
                category: "Diffusion",
                description: "Wide 12-neighbor 3-row kernel (/48) with fine detail",
                supports_serpentine: true,
                supports_error_strength: true,
                supports_halftone: false,
                supports_krita_mode: false,
            },
            Stucki => AlgorithmInfo {
                id: "Stucki",
                name: "Stucki",
                category: "Diffusion",
                description: "Sharp 12-neighbor 3-row kernel (/42) with clean edges",
                supports_serpentine: true,
                supports_error_strength: true,
                supports_halftone: false,
                supports_krita_mode: false,
            },
            Atkinson => AlgorithmInfo {
                id: "Atkinson",
                name: "Atkinson (Macintosh)",
                category: "Diffusion",
                description: "Bill Atkinson 6/8 diffusion - iconic high-contrast crispness",
                supports_serpentine: true,
                supports_error_strength: true,
                supports_halftone: false,
                supports_krita_mode: false,
            },
            Burkes => AlgorithmInfo {
                id: "Burkes",
                name: "Burkes",
                category: "Diffusion",
                description: "Fast 2-row Stucki simplification (/32)",
                supports_serpentine: true,
                supports_error_strength: true,
                supports_halftone: false,
                supports_krita_mode: false,
            },
            Sierra => AlgorithmInfo {
                id: "Sierra",
                name: "Sierra (Full 3-Row)",
                category: "Diffusion",
                description: "Frankie Sierra 10-neighbor 3-row kernel (/32)",
                supports_serpentine: true,
                supports_error_strength: true,
                supports_halftone: false,
                supports_krita_mode: false,
            },
            SierraTwoRow => AlgorithmInfo {
                id: "SierraTwoRow",
                name: "Sierra Two-Row",
                category: "Diffusion",
                description: "Balanced 7-neighbor 2-row Sierra kernel (/16)",
                supports_serpentine: true,
                supports_error_strength: true,
                supports_halftone: false,
                supports_krita_mode: false,
            },
            SierraLite => AlgorithmInfo {
                id: "SierraLite",
                name: "Sierra Lite",
                category: "Diffusion",
                description: "Ultra-fast 3-neighbor Sierra kernel (2,1,1 / 4)",
                supports_serpentine: true,
                supports_error_strength: true,
                supports_halftone: false,
                supports_krita_mode: false,
            },
            StevensonArce => AlgorithmInfo {
                id: "StevensonArce",
                name: "Stevenson-Arce",
                category: "Diffusion",
                description: "Hexagonal-inspired wide 4-row kernel (/200)",
                supports_serpentine: true,
                supports_error_strength: true,
                supports_halftone: false,
                supports_krita_mode: false,
            },
            Fan => AlgorithmInfo {
                id: "Fan",
                name: "Fan",
                category: "Diffusion",
                description: "Asymmetric 4-neighbor kernel reducing diagonal worms (/16)",
                supports_serpentine: true,
                supports_error_strength: true,
                supports_halftone: false,
                supports_krita_mode: false,
            },
            ShiauFan4 => AlgorithmInfo {
                id: "ShiauFan4",
                name: "Shiau-Fan (4-Tap)",
                category: "Diffusion",
                description: "Patented printer error diffusion breaking midtone artifacts (/8)",
                supports_serpentine: true,
                supports_error_strength: true,
                supports_halftone: false,
                supports_krita_mode: false,
            },
            ShiauFan5 => AlgorithmInfo {
                id: "ShiauFan5",
                name: "Shiau-Fan (5-Tap)",
                category: "Diffusion",
                description: "5-tap wide Shiau-Fan printer diffusion (/16)",
                supports_serpentine: true,
                supports_error_strength: true,
                supports_halftone: false,
                supports_krita_mode: false,
            },
            Ostromoukhov => AlgorithmInfo {
                id: "Ostromoukhov",
                name: "Ostromoukhov (Variable)",
                category: "Diffusion",
                description: "State-of-the-art intensity-adaptive 256-entry variable coefficients",
                supports_serpentine: true,
                supports_error_strength: true,
                supports_halftone: false,
                supports_krita_mode: false,
            },
            ZhouFang => AlgorithmInfo {
                id: "ZhouFang",
                name: "Zhou-Fang (Modulated)",
                category: "Diffusion",
                description: "Variable coefficients + threshold modulation for worm-free tones",
                supports_serpentine: true,
                supports_error_strength: true,
                supports_halftone: false,
                supports_krita_mode: false,
            },
            StochasticErrorDiffusion => AlgorithmInfo {
                id: "StochasticErrorDiffusion",
                name: "Stochastic Diffusion",
                category: "Diffusion",
                description: "Randomized per-pixel kernel weights for organic film grain",
                supports_serpentine: true,
                supports_error_strength: true,
                supports_halftone: false,
                supports_krita_mode: false,
            },
            RiemersmaHilbert => AlgorithmInfo {
                id: "RiemersmaHilbert",
                name: "Riemersma (Hilbert Curve)",
                category: "Artistic",
                description: "Space-filling Hilbert curve 1D error diffusion with decay queue",
                supports_serpentine: false,
                supports_error_strength: true,
                supports_halftone: false,
                supports_krita_mode: false,
            },
            WhiteNoise => AlgorithmInfo {
                id: "WhiteNoise",
                name: "White Noise 2D",
                category: "Artistic",
                description: "Seeded 2D white noise threshold dithering",
                supports_serpentine: false,
                supports_error_strength: false,
                supports_halftone: false,
                supports_krita_mode: true,
            },
            HalftoneDot => AlgorithmInfo {
                id: "HalftoneDot",
                name: "Halftone Screen",
                category: "Artistic",
                description: "Rotated procedural screen (Circle/Diamond/Line/Cross/Ellipse)",
                supports_serpentine: false,
                supports_error_strength: false,
                supports_halftone: true,
                supports_krita_mode: true,
            },
            CmykHalftone => AlgorithmInfo {
                id: "CmykHalftone",
                name: "CMYK 4-Plate Halftone",
                category: "Artistic",
                description: "Authentic offset-print C(15)/M(75)/Y(0)/K(45) rotated plates",
                supports_serpentine: false,
                supports_error_strength: false,
                supports_halftone: true,
                supports_krita_mode: false,
            },
            KnuthDotDiffusion => AlgorithmInfo {
                id: "KnuthDotDiffusion",
                name: "Knuth Dot Diffusion",
                category: "Artistic",
                description: "Donald Knuth 8x8 class-matrix parallel dot diffusion",
                supports_serpentine: false,
                supports_error_strength: true,
                supports_halftone: false,
                supports_krita_mode: false,
            },
            Patterning2x2 => AlgorithmInfo {
                id: "Patterning2x2",
                name: "Patterning 2x2 Stipple",
                category: "Artistic",
                description: "Classic 5-tone 2x2 pixel-art density block patterning",
                supports_serpentine: false,
                supports_error_strength: false,
                supports_halftone: false,
                supports_krita_mode: false,
            },
            Patterning3x3 => AlgorithmInfo {
                id: "Patterning3x3",
                name: "Patterning 3x3 Stipple",
                category: "Artistic",
                description: "10-tone 3x3 print/woodcut subpixel density patterning",
                supports_serpentine: false,
                supports_error_strength: false,
                supports_halftone: false,
                supports_krita_mode: false,
            },
            AsciiMosaic => AlgorithmInfo {
                id: "AsciiMosaic",
                name: "ASCII 8x8 Glyph Mosaic",
                category: "Artistic",
                description: "Luminance-mapped 8x8 bitmap ASCII typography renderer",
                supports_serpentine: false,
                supports_error_strength: false,
                supports_halftone: false,
                supports_krita_mode: false,
            },
            ModulationWave => AlgorithmInfo {
                id: "ModulationWave",
                name: "Modulation Wave (Signal)",
                category: "Signal",
                description: "Luminance-modulated sine wave scanlines or UV wave warp",
                supports_serpentine: false,
                supports_error_strength: false,
                supports_halftone: true,
                supports_krita_mode: false,
            },
            RuttEtraScanline => AlgorithmInfo {
                id: "RuttEtraScanline",
                name: "Rutt/Etra 3D Scanlines",
                category: "Signal",
                description: "3D elevation-displaced horizontal scanlines with horizon occlusion",
                supports_serpentine: false,
                supports_error_strength: false,
                supports_halftone: true,
                supports_krita_mode: false,
            },
            ChromaLumaDelay => AlgorithmInfo {
                id: "ChromaLumaDelay",
                name: "Chroma / Luma Delay (VHS)",
                category: "Signal",
                description: "YUV horizontal chroma blur and right-shift analog tape bleed",
                supports_serpentine: false,
                supports_error_strength: false,
                supports_halftone: true,
                supports_krita_mode: false,
            },
            FmAmWaveform => AlgorithmInfo {
                id: "FmAmWaveform",
                name: "FM / AM Radio Waveform",
                category: "Signal",
                description: "Brightness-driven pulse-width and phase carrier wave modulation",
                supports_serpentine: false,
                supports_error_strength: false,
                supports_halftone: true,
                supports_krita_mode: false,
            },
            LineEngraving => AlgorithmInfo {
                id: "LineEngraving",
                name: "Variable-Width Engraving",
                category: "Artistic",
                description: "Woodcut/banknote parallel, angled, or concentric line engraving",
                supports_serpentine: false,
                supports_error_strength: false,
                supports_halftone: true,
                supports_krita_mode: false,
            },
            VoronoiStipple => AlgorithmInfo {
                id: "VoronoiStipple",
                name: "Voronoi / Stippling",
                category: "Artistic",
                description: "Density-weighted stipple dots or average-color Voronoi cells",
                supports_serpentine: false,
                supports_error_strength: false,
                supports_halftone: true,
                supports_krita_mode: false,
            },
            PixelSort => AlgorithmInfo {
                id: "PixelSort",
                name: "Pixel Sorting",
                category: "Signal",
                description: "Brightness-thresholded row/column pixel sorting streaks",
                supports_serpentine: false,
                supports_error_strength: false,
                supports_halftone: true,
                supports_krita_mode: false,
            },
            JpegDctBlocks => AlgorithmInfo {
                id: "JpegDctBlocks",
                name: "JPEG / DCT 8x8 Blocks",
                category: "Signal",
                description: "Real 8x8 2D Discrete Cosine Transform quantization artifacts",
                supports_serpentine: false,
                supports_error_strength: false,
                supports_halftone: true,
                supports_krita_mode: false,
            },
            BitPlaneXor => AlgorithmInfo {
                id: "BitPlaneXor",
                name: "Bit-Plane & Bitwise XOR",
                category: "Signal",
                description: "RGB bit-plane slicing and coordinate XOR/AND fractal math",
                supports_serpentine: false,
                supports_error_strength: false,
                supports_halftone: true,
                supports_krita_mode: false,
            },
            ReactionDiffusion => AlgorithmInfo {
                id: "ReactionDiffusion",
                name: "Reaction-Diffusion (Turing)",
                category: "Signal",
                description: "Multi-pass Gray-Scott chemical coral/fingerprint Turing patterns",
                supports_serpentine: false,
                supports_error_strength: false,
                supports_halftone: true,
                supports_krita_mode: false,
            },
            DatamoshSmear => AlgorithmInfo {
                id: "DatamoshSmear",
                name: "Datamosh Optical Smear",
                category: "Signal",
                description: "Persistent feedback smear displaced by brightness/motion gradients",
                supports_serpentine: false,
                supports_error_strength: false,
                supports_halftone: true,
                supports_krita_mode: false,
            },
            SlitScanTime => AlgorithmInfo {
                id: "SlitScanTime",
                name: "Slit-Scan Time Displace",
                category: "Signal",
                description: "Ring-buffer temporal slit-scan across past video frames",
                supports_serpentine: false,
                supports_error_strength: false,
                supports_halftone: true,
                supports_krita_mode: false,
            },
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ColorSpace {
    OkLab,
    CieLab,
    LinearRgb,
    Srgb,
    Redmean,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum KritaColorMode {
    /// Krita palettize.cpp: Per-channel offset `(t - 0.5) * spread` then nearest palette match
    PerChannelOffset,
    /// Krita palettize.cpp: Find 2 nearest palette colors stably sorted by index, blend by distance ratio vs threshold
    NearestTwo,
    /// Krita KisDitherMaths::apply_dither(f, d, s): Unbiased bit-depth/level quantization
    UnbiasedDepth,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum AlphaMode {
    Preserve,
    Clip,
    Dither,
    OpaqueBg,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum HalftoneShape {
    Circle,
    Diamond,
    Line,
    Cross,
    Ellipse,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum TemporalMode {
    /// Fixed screen-space pattern across frames (zero boil on static areas)
    Locked,
    /// Golden-ratio R2 low-discrepancy per-frame shift (smooth filmic motion)
    GoldenRatio,
    /// Per-frame hash seed animation
    AnimatedNoise,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum GrayscaleMode {
    None,
    Rec709,
    Desaturate,
    RedChannel,
    GreenChannel,
    BlueChannel,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum PaletteSource {
    Preset,
    UniformLevels,
    Custom,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum QuantizeMethod {
    MedianCut,
    KMeansOkLab,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum PatternValueMode {
    Auto,
    Lightness,
    Alpha,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct DitherSettings {
    pub algorithm: Algorithm,
    pub color_space: ColorSpace,
    pub krita_color_mode: KritaColorMode,
    /// Krita spread / ordered offset scale (0.0..2.0, default 0.35 for per-channel, 1.0 for nearest-2)
    pub spread: f32,
    /// Error diffusion strength / multiplier (0.0..1.5, default 1.0)
    pub error_strength: f32,
    /// Serpentine alternating scan direction for error diffusion
    pub serpentine: bool,
    /// Optional noise jitter injected before quantization (0.0..0.5)
    pub noise_jitter: f32,
    /// Seed for stochastic / noise dithering
    pub seed: u64,
    /// Halftone screen frequency (cell size in pixels, 2.0..32.0)
    pub halftone_cell: f32,
    /// Halftone screen angle in degrees (0..180)
    pub halftone_angle: f32,
    /// Halftone dot shape
    pub halftone_shape: HalftoneShape,
    /// Pattern tile scale (1..8)
    pub pattern_scale: u32,
    /// Krita KisDitherUtil pattern value channel
    pub pattern_value_mode: PatternValueMode,
    /// Alpha handling mode (from Krita palettize.cpp)
    pub alpha_mode: AlphaMode,
    pub alpha_clip: f32,
    /// Temporal video dithering mode
    pub temporal_mode: TemporalMode,
    /// Anti-flicker temporal blend for video (0.0..0.8)
    pub temporal_stability: f32,
    /// Threshold bias (-0.5..0.5)
    pub threshold_bias: f32,
    /// Riemersma queue size (4..32)
    pub riemersma_queue: u32,
    /// Riemersma decay ratio (0.05..0.5)
    pub riemersma_ratio: f32,
}

impl Default for DitherSettings {
    fn default() -> Self {
        Self {
            algorithm: Algorithm::KritaBlueNoise64,
            color_space: ColorSpace::OkLab,
            krita_color_mode: KritaColorMode::PerChannelOffset,
            spread: 0.45,
            error_strength: 1.0,
            serpentine: true,
            noise_jitter: 0.0,
            seed: 1337,
            halftone_cell: 6.0,
            halftone_angle: 45.0,
            halftone_shape: HalftoneShape::Circle,
            pattern_scale: 1,
            pattern_value_mode: PatternValueMode::Auto,
            alpha_mode: AlphaMode::Preserve,
            alpha_clip: 0.5,
            temporal_mode: TemporalMode::Locked,
            temporal_stability: 0.0,
            threshold_bias: 0.0,
            riemersma_queue: 16,
            riemersma_ratio: 0.125,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct PaletteSettings {
    pub source: PaletteSource,
    pub preset_id: String,
    /// For UniformLevels: levels per channel (2 = 1-bit per channel = 8 colors; 4 = 64 colors)
    pub levels_r: u8,
    pub levels_g: u8,
    pub levels_b: u8,
    pub uniform_monochrome: bool,
    /// Custom palette RGBA/RGB colors
    pub custom_colors: Vec<[u8; 3]>,
    /// Optional 1-bit / duotone ink & paper colors when using 2-color monochrome
    pub ink_color: [u8; 3],
    pub paper_color: [u8; 3],
    pub use_custom_duotone: bool,
}

impl Default for PaletteSettings {
    fn default() -> Self {
        Self {
            source: PaletteSource::Preset,
            preset_id: "pico8".to_string(),
            levels_r: 4,
            levels_g: 4,
            levels_b: 4,
            uniform_monochrome: false,
            custom_colors: vec![
                [18, 17, 34],
                [94, 110, 230],
                [36, 191, 168],
                [221, 217, 238],
            ],
            ink_color: [16, 18, 28],
            paper_color: [238, 235, 224],
            use_custom_duotone: false,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct AdjustSettings {
    /// Pixelate / downsample factor before dithering (1..16)
    pub pixel_scale: u32,
    /// Upscale back to original resolution with crisp nearest neighbor
    pub upscale_output: bool,
    pub exposure: f32,       // -2.0..2.0 EV
    pub brightness: f32,     // -1.0..1.0
    pub contrast: f32,       // -1.0..1.0
    pub gamma: f32,          // 0.2..3.0
    pub highlights: f32,     // -1.0..1.0
    pub shadows: f32,        // -1.0..1.0
    pub saturation: f32,     // -1.0..2.0
    pub hue_shift: f32,      // -180.0..180.0
    pub temperature: f32,    // -1.0..1.0
    pub tint: f32,           // -1.0..1.0
    pub grayscale: GrayscaleMode,
    pub invert: bool,
    pub sharpen: f32,        // 0.0..2.0
    pub blur: f32,           // 0.0..8.0 radius
    pub sobel_edge_mix: f32, // 0.0..1.0 (darkens edges pre-dither for ink-art look)
    pub flip_h: bool,
    pub flip_v: bool,
    pub rotate_90: u8,       // 0, 1, 2, 3
}

impl Default for AdjustSettings {
    fn default() -> Self {
        Self {
            pixel_scale: 1,
            upscale_output: true,
            exposure: 0.0,
            brightness: 0.0,
            contrast: 0.0,
            gamma: 1.0,
            highlights: 0.0,
            shadows: 0.0,
            saturation: 0.0,
            hue_shift: 0.0,
            temperature: 0.0,
            tint: 0.0,
            grayscale: GrayscaleMode::None,
            invert: false,
            sharpen: 0.0,
            blur: 0.0,
            sobel_edge_mix: 0.0,
            flip_h: false,
            flip_v: false,
            rotate_90: 0,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct EffectsSettings {
    /// CRT horizontal scanlines intensity (0.0..1.0)
    pub scanlines: f32,
    pub scanline_spacing: u32, // 2..8
    /// CRT barrel distortion curvature (0.0..0.5)
    pub crt_curvature: f32,
    /// Phosphor bloom / glow intensity (0.0..1.5)
    pub bloom: f32,
    pub bloom_threshold: f32, // 0.2..0.95
    pub bloom_radius: u32,    // 1..12
    /// Chromatic aberration horizontal shift in pixels (0.0..12.0)
    pub chromatic_aberration: f32,
    /// LCD / retro pixel grid intensity (0.0..1.0)
    pub pixel_grid: f32,
    /// Vignette strength (0.0..1.0)
    pub vignette: f32,
    /// Film grain / paper noise (0.0..0.5)
    pub film_grain: f32,
    /// Blend between original (0.0) and processed (1.0)
    pub effect_mix: f32,
}

impl Default for EffectsSettings {
    fn default() -> Self {
        Self {
            scanlines: 0.0,
            scanline_spacing: 3,
            crt_curvature: 0.0,
            bloom: 0.0,
            bloom_threshold: 0.65,
            bloom_radius: 4,
            chromatic_aberration: 0.0,
            pixel_grid: 0.0,
            vignette: 0.0,
            film_grain: 0.0,
            effect_mix: 1.0,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct RenderConfig {
    pub dither: DitherSettings,
    pub palette: PaletteSettings,
    pub adjust: AdjustSettings,
    pub effects: EffectsSettings,
    pub timeline: crate::keyframes::TimelineSettings,
}

impl Default for RenderConfig {
    fn default() -> Self {
        Self {
            dither: DitherSettings::default(),
            palette: PaletteSettings::default(),
            adjust: AdjustSettings::default(),
            effects: EffectsSettings::default(),
            timeline: crate::keyframes::TimelineSettings::default(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StylePreset {
    pub id: String,
    pub name: String,
    pub description: String,
    pub config: RenderConfig,
    /// Optional multi-pass modular FX chain (unpacked onto Video timeline or run in Image mode!)
    #[serde(default)]
    pub effect_chain: Vec<crate::nle::EffectLayer>,
}

pub fn builtin_style_presets() -> Vec<StylePreset> {
    use crate::nle::{BlendMode, EffectKind, EffectLayer};
    let mut presets = Vec::new();

    // Chain 0: Phosphor Modulation (Vertical Luminous Cyan Scanline Contour Modulation + Bloom + Grain)
    {
        let mut c = RenderConfig::default();
        c.dither.algorithm = Algorithm::ModulationWave;
        c.dither.halftone_cell = 8.0;
        c.dither.halftone_angle = 135.0; // vertical contour modulation mode
        c.dither.spread = 0.72;
        c.dither.threshold_bias = -0.10;
        c.palette.source = PaletteSource::Custom;
        c.palette.custom_colors = vec![[8, 11, 11], [156, 252, 232]];
        c.adjust.contrast = 0.22;

        let mut l1 = EffectLayer::new(98, EffectKind::Dither);
        l1.name = "Phosphor Modulation".into();
        l1.dither_config = Some(c.clone());

        let mut l2 = EffectLayer::new(99, EffectKind::Bloom);
        l2.name = "Cyan Phosphor Bloom".into();
        l2.params.insert("threshold".into(), 0.22);
        l2.params.insert("intensity".into(), 1.30);
        l2.params.insert("radius".into(), 6.0);

        let mut l3 = EffectLayer::new(100, EffectKind::FilmGrain);
        l3.name = "Matte Grain".into();
        l3.params.insert("amount".into(), 0.08);

        presets.push(StylePreset {
            id: "chain_phosphor_modulation".into(),
            name: "Phosphor Modulation [Chain]".into(),
            description: "Vertical cyan luminance-modulated scanline contours + phosphor bloom + grain".into(),
            config: c,
            effect_chain: vec![l1, l2, l3],
        });
    }

    // Chain 1: 1-Bit Retro Print (Levels/Contrast -> Variable-Width Engraving -> Atkinson Dither)
    {
        let mut c = RenderConfig::default();
        c.dither.algorithm = Algorithm::Atkinson;
        c.dither.serpentine = true;
        c.palette.source = PaletteSource::Custom;
        c.palette.custom_colors = vec![[10, 10, 12], [244, 240, 232]];
        c.adjust.grayscale = GrayscaleMode::Rec709;
        c.adjust.contrast = 0.40;

        let mut l1 = EffectLayer::new(101, EffectKind::ColorGrade);
        l1.name = "Levels & Contrast".into();
        l1.params.insert("contrast".into(), 0.45);
        l1.params.insert("gamma".into(), 0.92);

        let mut l2 = EffectLayer::new(102, EffectKind::Engraving);
        l2.name = "Line Engraving".into();
        l2.opacity = 0.55;
        l2.blend_mode = BlendMode::Multiply;
        l2.params.insert("line_count".into(), 110.0);
        l2.params.insert("angle".into(), 22.0);

        let mut l3 = EffectLayer::new(103, EffectKind::Dither);
        l3.name = "Atkinson 1-Bit".into();
        l3.dither_config = Some(c.clone());

        presets.push(StylePreset {
            id: "chain_1bit_retro_print".into(),
            name: "1-Bit Retro Print [Chain]".into(),
            description: "Levels/Contrast -> Variable-Width Engraving -> Atkinson 1-Bit Dither".into(),
            config: c,
            effect_chain: vec![l1, l2, l3],
        });
    }

    // Chain 2: Broken Broadcast (Chroma Delay -> Frequency Modulation -> CRT Barrel + Bloom)
    {
        let mut c = RenderConfig::default();
        c.dither.algorithm = Algorithm::FmAmWaveform;
        c.palette.source = PaletteSource::Custom;
        c.palette.custom_colors = vec![[8, 12, 16], [190, 245, 235]];

        let mut l1 = EffectLayer::new(104, EffectKind::ChromaDelay);
        l1.name = "Chroma Delay".into();
        l1.params.insert("shift".into(), 10.0);
        l1.params.insert("blur".into(), 9.0);
        l1.params.insert("chroma_gain".into(), 1.45);

        let mut l2 = EffectLayer::new(105, EffectKind::ModulationWave);
        l2.name = "FM Wave Warp".into();
        l2.opacity = 0.80;
        l2.params.insert("frequency".into(), 0.38);
        l2.params.insert("amplitude".into(), 10.0);
        l2.params.insert("warp".into(), 0.45);

        let mut l3 = EffectLayer::new(106, EffectKind::CrtScanlines);
        l3.name = "CRT Barrel".into();
        l3.params.insert("scanlines".into(), 0.48);
        l3.params.insert("pitch".into(), 3.0);
        l3.params.insert("curvature".into(), 0.22);
        l3.params.insert("bloom".into(), 0.45);

        let mut l4 = EffectLayer::new(107, EffectKind::Bloom);
        l4.name = "Broadcast Bloom".into();
        l4.params.insert("threshold".into(), 0.52);
        l4.params.insert("intensity".into(), 0.70);
        l4.params.insert("radius".into(), 4.0);

        presets.push(StylePreset {
            id: "chain_broken_broadcast".into(),
            name: "Broken Broadcast [Chain]".into(),
            description: "Chroma Delay -> Frequency Modulation -> CRT Barrel + Bloom".into(),
            config: c,
            effect_chain: vec![l1, l2, l3, l4],
        });
    }

    // Chain 3: Liquid Data (Slit-Scan -> Pixel Sorting -> Ordered Bayer Dither)
    {
        let mut c = RenderConfig::default();
        c.dither.algorithm = Algorithm::Bayer4;
        c.dither.spread = 0.52;
        c.palette.source = PaletteSource::Preset;
        c.palette.preset_id = "vaporwave".into();

        let mut l1 = EffectLayer::new(108, EffectKind::SlitScan);
        l1.name = "Slit-Scan Wave".into();
        l1.params.insert("depth".into(), 26.0);
        l1.params.insert("map_mode".into(), 1.0);
        l1.params.insert("freq".into(), 2.2);

        let mut l2 = EffectLayer::new(109, EffectKind::PixelSort);
        l2.name = "Pixel Sorting".into();
        l2.params.insert("low_thresh".into(), 0.24);
        l2.params.insert("high_thresh".into(), 0.80);
        l2.params.insert("vertical".into(), 0.0);

        let mut l3 = EffectLayer::new(110, EffectKind::Dither);
        l3.name = "Ordered Bayer 4x4".into();
        l3.dither_config = Some(c.clone());

        presets.push(StylePreset {
            id: "chain_liquid_data".into(),
            name: "Liquid Data [Chain]".into(),
            description: "Slit-Scan Time Displace -> Pixel Sorting -> Ordered Bayer 4x4".into(),
            config: c,
            effect_chain: vec![l1, l2, l3],
        });
    }

    // Chain 4: Phosphor Rutt/Etra (3D Scanline Displacement + Cyan Phosphor + Bloom Glow)
    {
        let mut c = RenderConfig::default();
        c.dither.algorithm = Algorithm::RuttEtraScanline;
        c.dither.halftone_cell = 5.0;
        c.dither.spread = 0.72;
        c.palette.source = PaletteSource::Custom;
        c.palette.custom_colors = vec![[5, 8, 9], [168, 255, 240]];

        let mut l1 = EffectLayer::new(111, EffectKind::Dither);
        l1.name = "Rutt/Etra 3D".into();
        l1.dither_config = Some(c.clone());

        let mut l2 = EffectLayer::new(112, EffectKind::Bloom);
        l2.name = "Phosphor Bloom".into();
        l2.params.insert("threshold".into(), 0.30);
        l2.params.insert("intensity".into(), 1.15);
        l2.params.insert("radius".into(), 5.0);

        presets.push(StylePreset {
            id: "chain_phosphor_rutt_etra".into(),
            name: "Phosphor Rutt/Etra [Chain]".into(),
            description: "Rutt/Etra 3D Scanline Terrain -> Cyan Phosphor + Bloom Glow".into(),
            config: c,
            effect_chain: vec![l1, l2],
        });
    }

    // 1. 1-Bit Statue / Noid Horror (Matches stark 1-bit Bayer ordered statue aesthetic!)
    {
        let mut c = RenderConfig::default();
        c.dither.algorithm = Algorithm::Bayer4;
        c.dither.color_space = ColorSpace::Srgb;
        c.dither.krita_color_mode = KritaColorMode::PerChannelOffset;
        c.dither.spread = 0.58;
        c.dither.threshold_bias = 0.04;
        c.palette.source = PaletteSource::Custom;
        c.palette.custom_colors = vec![[0, 0, 0], [255, 255, 255]];
        c.adjust.pixel_scale = 2;
        c.adjust.upscale_output = true;
        c.adjust.grayscale = GrayscaleMode::Rec709;
        c.adjust.contrast = 0.55;
        c.adjust.brightness = 0.06;
        c.adjust.highlights = 0.25;
        c.adjust.shadows = -0.25;
        c.adjust.sharpen = 0.45;
        presets.push(StylePreset {
            id: "noir_statue_1bit".into(),
            name: "1-Bit Statue / Noid".into(),
            description: "Stark pure B&W Bayer 4x4 ordered 1-bit horror / Obra Dinn aesthetic".into(),
            config: c,
            effect_chain: Vec::new(),
        });
    }

    // 2. Crimson Noir (Black / White / Vivid Crimson Red — 3-color graphic novel look)
    {
        let mut c = RenderConfig::default();
        c.dither.algorithm = Algorithm::Bayer4;
        c.dither.color_space = ColorSpace::OkLab;
        c.dither.krita_color_mode = KritaColorMode::PerChannelOffset;
        c.dither.spread = 0.42;
        c.palette.source = PaletteSource::Custom;
        c.palette.custom_colors = vec![[8, 8, 10], [218, 28, 52], [248, 246, 240]];
        c.adjust.pixel_scale = 2;
        c.adjust.contrast = 0.28;
        c.adjust.saturation = 0.25;
        c.adjust.sharpen = 0.30;
        presets.push(StylePreset {
            id: "crimson_noir_3col".into(),
            name: "Crimson Noir (B/W/Red)".into(),
            description: "High-contrast black, stark white & vivid crimson 3-color Bayer dither".into(),
            config: c,
            effect_chain: Vec::new(),
        });
    }

    // 3. Red & Blue Duotone (Pure 2-Color Red + Blue!)
    {
        let mut c = RenderConfig::default();
        c.dither.algorithm = Algorithm::Bayer4;
        c.dither.color_space = ColorSpace::Srgb;
        c.dither.krita_color_mode = KritaColorMode::PerChannelOffset;
        c.dither.spread = 0.55;
        c.palette.source = PaletteSource::Custom;
        c.palette.custom_colors = vec![[18, 42, 168], [236, 30, 50]];
        c.adjust.pixel_scale = 2;
        c.adjust.grayscale = GrayscaleMode::Rec709;
        c.adjust.contrast = 0.30;
        presets.push(StylePreset {
            id: "red_blue_duotone".into(),
            name: "Red & Blue Only".into(),
            description: "2-color electric blue shadows & crimson red highlights".into(),
            config: c,
            effect_chain: Vec::new(),
        });
    }

    // 4. Obra Dinn 1-Bit (Classic Macintosh / Lucas Pope warm-cream 1-bit)
    {
        let mut c = RenderConfig::default();
        c.dither.algorithm = Algorithm::Bayer8;
        c.dither.color_space = ColorSpace::Srgb;
        c.dither.krita_color_mode = KritaColorMode::PerChannelOffset;
        c.dither.spread = 0.62;
        c.palette.source = PaletteSource::Custom;
        c.palette.custom_colors = vec![[51, 51, 25], [229, 255, 254]];
        c.adjust.pixel_scale = 2;
        c.adjust.grayscale = GrayscaleMode::Rec709;
        c.adjust.contrast = 0.35;
        c.adjust.sobel_edge_mix = 0.18;
        presets.push(StylePreset {
            id: "obra_dinn_1bit".into(),
            name: "Obra Dinn 1-Bit".into(),
            description: "Bayer 8x8 1-bit with subtle Sobel ink contours on phosphor ice-cream".into(),
            config: c,
            effect_chain: Vec::new(),
        });
    }

    // 5. Pure B&W Floyd-Steinberg
    {
        let mut c = RenderConfig::default();
        c.dither.algorithm = Algorithm::FloydSteinberg;
        c.dither.serpentine = true;
        c.dither.error_strength = 1.0;
        c.palette.source = PaletteSource::Custom;
        c.palette.custom_colors = vec![[0, 0, 0], [255, 255, 255]];
        c.adjust.grayscale = GrayscaleMode::Rec709;
        c.adjust.contrast = 0.20;
        presets.push(StylePreset {
            id: "bw_pure_floyd".into(),
            name: "Pure B&W Floyd-Steinberg".into(),
            description: "Crisp black & white serpentine Floyd-Steinberg error diffusion".into(),
            config: c,
            effect_chain: Vec::new(),
        });
    }

    // 6. Manga Halftone Ink
    {
        let mut c = RenderConfig::default();
        c.dither.algorithm = Algorithm::HalftoneDot;
        c.dither.halftone_cell = 5.0;
        c.dither.halftone_angle = 45.0;
        c.dither.halftone_shape = HalftoneShape::Circle;
        c.dither.spread = 0.90;
        c.palette.source = PaletteSource::Custom;
        c.palette.custom_colors = vec![[12, 12, 14], [248, 247, 242]];
        c.adjust.grayscale = GrayscaleMode::Rec709;
        c.adjust.contrast = 0.38;
        c.adjust.sobel_edge_mix = 0.45;
        presets.push(StylePreset {
            id: "manga_screentone".into(),
            name: "Manga Halftone Ink".into(),
            description: "45-deg halftone dots + Sobel black ink outlines on manga stock".into(),
            config: c,
            effect_chain: Vec::new(),
        });
    }

    // 7. Krita Blue Noise Lab
    {
        let mut c = RenderConfig::default();
        c.dither.algorithm = Algorithm::KritaBlueNoise64;
        c.dither.color_space = ColorSpace::CieLab;
        c.dither.krita_color_mode = KritaColorMode::NearestTwo;
        c.dither.spread = 0.85;
        c.palette.source = PaletteSource::Preset;
        c.palette.preset_id = "endesga32".to_string();
        presets.push(StylePreset {
            id: "krita_blue_noise_lab".into(),
            name: "Blue Noise (CIELAB)".into(),
            description: "64x64 blue noise with Nearest-2 CIELAB palettization".into(),
            config: c,
            effect_chain: Vec::new(),
        });
    }

    // 2. Classic 1-Bit Macintosh Atkinson
    {
        let mut c = RenderConfig::default();
        c.dither.algorithm = Algorithm::Atkinson;
        c.dither.serpentine = true;
        c.dither.error_strength = 1.0;
        c.palette.source = PaletteSource::Preset;
        c.palette.preset_id = "mono_1bit".to_string();
        c.palette.use_custom_duotone = true;
        c.palette.ink_color = [18, 20, 26];
        c.palette.paper_color = [235, 232, 222];
        c.adjust.contrast = 0.15;
        c.adjust.sharpen = 0.35;
        presets.push(StylePreset {
            id: "mac_atkinson_1bit".into(),
            name: "1-Bit Mac Atkinson".into(),
            description: "Crisp Bill Atkinson HyperCard 1-bit aesthetic on warm paper".into(),
            config: c,
            effect_chain: Vec::new(),
        });
    }

    // 3. GameBoy DMG LCD
    {
        let mut c = RenderConfig::default();
        c.dither.algorithm = Algorithm::Bayer4;
        c.dither.krita_color_mode = KritaColorMode::PerChannelOffset;
        c.dither.spread = 0.42;
        c.palette.source = PaletteSource::Preset;
        c.palette.preset_id = "gameboy_dmg".to_string();
        c.adjust.pixel_scale = 3;
        c.adjust.contrast = 0.12;
        c.effects.pixel_grid = 0.35;
        c.effects.vignette = 0.25;
        presets.push(StylePreset {
            id: "gameboy_dmg".into(),
            name: "GameBoy DMG LCD".into(),
            description: "Bayer 4x4 4-shade olive LCD with pixel grid".into(),
            config: c,
            effect_chain: Vec::new(),
        });
    }

    // 4. Ostromoukhov Fine Art Print
    {
        let mut c = RenderConfig::default();
        c.dither.algorithm = Algorithm::Ostromoukhov;
        c.dither.color_space = ColorSpace::OkLab;
        c.dither.serpentine = true;
        c.palette.source = PaletteSource::Preset;
        c.palette.preset_id = "risograph".to_string();
        c.adjust.contrast = 0.10;
        c.effects.film_grain = 0.08;
        presets.push(StylePreset {
            id: "ostromoukhov_riso".into(),
            name: "Ostromoukhov Risograph".into(),
            description: "Variable-coefficient worm-free diffusion in Risograph ink".into(),
            config: c,
            effect_chain: Vec::new(),
        });
    }

    // 5. CMYK Newsprint Halftone
    {
        let mut c = RenderConfig::default();
        c.dither.algorithm = Algorithm::CmykHalftone;
        c.dither.halftone_cell = 7.0;
        c.dither.halftone_shape = HalftoneShape::Circle;
        c.adjust.saturation = 0.25;
        c.effects.film_grain = 0.10;
        c.effects.vignette = 0.18;
        presets.push(StylePreset {
            id: "cmyk_newsprint".into(),
            name: "CMYK Offset Newsprint".into(),
            description: "True 4-plate rotated C(15)/M(75)/Y(0)/K(45) halftone print".into(),
            config: c,
            effect_chain: Vec::new(),
        });
    }

    // 6. Cyber Phosphor CRT
    {
        let mut c = RenderConfig::default();
        c.dither.algorithm = Algorithm::Bayer8;
        c.dither.spread = 0.55;
        c.palette.source = PaletteSource::Preset;
        c.palette.preset_id = "phosphor_green".to_string();
        c.adjust.pixel_scale = 2;
        c.adjust.contrast = 0.22;
        c.effects.scanlines = 0.45;
        c.effects.scanline_spacing = 3;
        c.effects.crt_curvature = 0.12;
        c.effects.bloom = 0.55;
        c.effects.bloom_threshold = 0.45;
        c.effects.chromatic_aberration = 2.0;
        c.effects.vignette = 0.45;
        presets.push(StylePreset {
            id: "cyber_crt".into(),
            name: "Cyber Phosphor CRT".into(),
            description: "Bayer 8x8 phosphor monitor with scanlines, bloom & curvature".into(),
            config: c,
            effect_chain: Vec::new(),
        });
    }

    // 7. Riemersma Hilbert Engraving
    {
        let mut c = RenderConfig::default();
        c.dither.algorithm = Algorithm::RiemersmaHilbert;
        c.dither.riemersma_queue = 16;
        c.dither.riemersma_ratio = 0.125;
        c.palette.source = PaletteSource::Preset;
        c.palette.preset_id = "sepia_ink".to_string();
        c.adjust.sobel_edge_mix = 0.22;
        c.effects.vignette = 0.25;
        presets.push(StylePreset {
            id: "riemersma_etching".into(),
            name: "Hilbert Etching".into(),
            description: "Riemersma space-filling curve with Sobel ink contour".into(),
            config: c,
            effect_chain: Vec::new(),
        });
    }

    // 8. PICO-8 Retro Pixel Video
    {
        let mut c = RenderConfig::default();
        c.dither.algorithm = Algorithm::BlueNoiseTemporal;
        c.dither.temporal_mode = TemporalMode::GoldenRatio;
        c.dither.krita_color_mode = KritaColorMode::NearestTwo;
        c.dither.spread = 0.75;
        c.palette.source = PaletteSource::Preset;
        c.palette.preset_id = "pico8".to_string();
        c.adjust.pixel_scale = 3;
        c.adjust.saturation = 0.20;
        presets.push(StylePreset {
            id: "pico8_temporal".into(),
            name: "PICO-8 Video Ready".into(),
            description: "Temporal Golden-Ratio Blue Noise in PICO-8 16 colors".into(),
            config: c,
            effect_chain: Vec::new(),
        });
    }

    // 9. ASCII Terminal
    {
        let mut c = RenderConfig::default();
        c.dither.algorithm = Algorithm::AsciiMosaic;
        c.palette.source = PaletteSource::Preset;
        c.palette.preset_id = "amber_crt".to_string();
        c.adjust.contrast = 0.20;
        c.effects.scanlines = 0.30;
        c.effects.bloom = 0.40;
        c.effects.vignette = 0.35;
        presets.push(StylePreset {
            id: "ascii_amber".into(),
            name: "ASCII Amber Terminal".into(),
            description: "8x8 bitmap glyph mosaic with amber CRT glow".into(),
            config: c,
            effect_chain: Vec::new(),
        });
    }

    // 10. Krita Unbiased 2-Bit Depth
    {
        let mut c = RenderConfig::default();
        c.dither.algorithm = Algorithm::KritaBlueNoise64;
        c.dither.krita_color_mode = KritaColorMode::UnbiasedDepth;
        c.palette.source = PaletteSource::UniformLevels;
        c.palette.levels_r = 4;
        c.palette.levels_g = 4;
        c.palette.levels_b = 4;
        presets.push(StylePreset {
            id: "krita_unbiased_2bit".into(),
            name: "Unbiased 6-Bit RGB".into(),
            description: "Unbiased bit-depth dithering preserving exact color levels".into(),
            config: c,
            effect_chain: Vec::new(),
        });
    }

    presets
}
