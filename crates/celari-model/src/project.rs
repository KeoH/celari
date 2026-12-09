use std::collections::{BTreeMap, HashMap};

use serde::{Deserialize, Serialize};

use crate::elements::{Symbol, TweenConfig};
use crate::error::ModelError;
use crate::ids::{
    AudioAssetId, BitmapAssetId, ColorSwatchId, ExternalLibraryId, FolderId, SceneId, SymbolId,
};
use crate::timeline::{Layer, Timeline};

/// Rational frame rate representation to avoid floating-point drift (e.g. 24000/1001 for 23.976 FPS).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct FrameRate {
    pub num: u32,
    pub den: u32,
}

impl FrameRate {
    pub const FPS_8: Self = Self { num: 8, den: 1 };
    pub const FPS_10: Self = Self { num: 10, den: 1 };
    pub const FPS_12: Self = Self { num: 12, den: 1 };
    pub const FPS_15: Self = Self { num: 15, den: 1 };
    pub const FPS_24: Self = Self { num: 24, den: 1 };
    pub const FPS_23_976: Self = Self {
        num: 24_000,
        den: 1001,
    };
    pub const FPS_25: Self = Self { num: 25, den: 1 };
    pub const FPS_29_97: Self = Self {
        num: 30_000,
        den: 1001,
    };
    pub const FPS_30: Self = Self { num: 30, den: 1 };
    pub const FPS_60: Self = Self { num: 60, den: 1 };

    /// Creates a validated rational frame rate (`num > 0` and `den > 0`).
    pub fn new(num: u32, den: u32) -> Result<Self, ModelError> {
        if num == 0 || den == 0 {
            return Err(ModelError::InvalidFrameRate { num, den });
        }
        Ok(Self { num, den })
    }

    /// Converts a floating-point FPS value into an exact rational `FrameRate`,
    /// snapping standard NTSC rates (`23.976` -> `24000/1001`, `29.97` -> `30000/1001`)
    /// and reducing custom decimals cleanly.
    pub fn from_f64(fps: f64) -> Result<Self, ModelError> {
        if !fps.is_finite() || fps <= 0.0 {
            return Err(ModelError::InvalidFrameRate { num: 0, den: 1 });
        }
        if (fps - 23.976).abs() < 0.01 {
            return Ok(Self::FPS_23_976);
        }
        if (fps - 29.97).abs() < 0.01 {
            return Ok(Self::FPS_29_97);
        }
        let rounded = fps.round();
        if (fps - rounded).abs() < 1e-4 && rounded >= 1.0 && rounded <= u32::MAX as f64 {
            return Ok(Self {
                num: rounded as u32,
                den: 1,
            });
        }
        let scale: u32 = 1000;
        let raw_num = (fps * f64::from(scale)).round().max(1.0) as u32;
        let g = gcd_u32(raw_num, scale);
        Ok(Self {
            num: raw_num / g,
            den: scale / g,
        })
    }

    /// Returns the frame rate as a floating-point frames-per-second value.
    pub fn as_f64(self) -> f64 {
        self.num as f64 / self.den as f64
    }

    /// Computes the exact sample index corresponding to `frame` using `u128` nearest-rounding.
    ///
    /// `sample = round(frame * sample_rate * den / num)` with zero floating-point drift.
    pub fn frame_to_sample(self, frame: u32, sample_rate: u32) -> u64 {
        if self.num == 0 || self.den == 0 || sample_rate == 0 {
            return 0;
        }
        let numerator = (frame as u128) * (sample_rate as u128) * (self.den as u128);
        let denominator = self.num as u128;
        ((numerator + denominator / 2) / denominator) as u64
    }

    /// Computes the 0-indexed frame containing `sample` using exact integer floor division.
    ///
    /// `frame = floor(sample * num / (sample_rate * den))`.
    pub fn sample_to_frame(self, sample: u64, sample_rate: u32) -> u32 {
        if self.num == 0 || self.den == 0 || sample_rate == 0 {
            return 0;
        }
        let numerator = (sample as u128) * (self.num as u128);
        let denominator = (sample_rate as u128) * (self.den as u128);
        (numerator / denominator).min(u32::MAX as u128) as u32
    }
}

impl Default for FrameRate {
    fn default() -> Self {
        Self::FPS_24
    }
}

fn gcd_u32(mut a: u32, mut b: u32) -> u32 {
    while b != 0 {
        let r = a % b;
        a = b;
        b = r;
    }
    a.max(1)
}

/// 8-bit sRGB color with straight alpha channel.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct ColorRgba8 {
    pub r: u8,
    pub g: u8,
    pub b: u8,
    pub a: u8,
}

impl ColorRgba8 {
    pub const TRANSPARENT: Self = Self::new(0, 0, 0, 0);
    pub const BLACK: Self = Self::new(0, 0, 0, 255);
    pub const WHITE: Self = Self::new(255, 255, 255, 255);

    pub const fn new(r: u8, g: u8, b: u8, a: u8) -> Self {
        Self { r, g, b, a }
    }

    pub const fn from_rgb(r: u8, g: u8, b: u8) -> Self {
        Self { r, g, b, a: 255 }
    }

    /// Parses `#RGB`, `#RGBA`, `#RRGGBB`, or `#RRGGBBAA` (leading `#` optional).
    pub fn from_hex(hex: &str) -> Result<Self, ModelError> {
        let s = hex.strip_prefix('#').unwrap_or(hex);
        let parse_byte = |pair: &str| {
            u8::from_str_radix(pair, 16).map_err(|_| ModelError::InvalidHexColor(hex.to_string()))
        };
        let expand_nibble = |ch: &str| {
            u8::from_str_radix(ch, 16)
                .map(|n| (n << 4) | n)
                .map_err(|_| ModelError::InvalidHexColor(hex.to_string()))
        };

        match s.len() {
            3 => Ok(Self::new(
                expand_nibble(&s[0..1])?,
                expand_nibble(&s[1..2])?,
                expand_nibble(&s[2..3])?,
                255,
            )),
            4 => Ok(Self::new(
                expand_nibble(&s[0..1])?,
                expand_nibble(&s[1..2])?,
                expand_nibble(&s[2..3])?,
                expand_nibble(&s[3..4])?,
            )),
            6 => Ok(Self::new(
                parse_byte(&s[0..2])?,
                parse_byte(&s[2..4])?,
                parse_byte(&s[4..6])?,
                255,
            )),
            8 => Ok(Self::new(
                parse_byte(&s[0..2])?,
                parse_byte(&s[2..4])?,
                parse_byte(&s[4..6])?,
                parse_byte(&s[6..8])?,
            )),
            _ => Err(ModelError::InvalidHexColor(hex.to_string())),
        }
    }

    /// Formats the color as `#RRGGBBAA` (or `#RRGGBB` if fully opaque via `to_hex_rgb`).
    pub fn to_hex(self) -> String {
        format!("#{:02X}{:02X}{:02X}{:02X}", self.r, self.g, self.b, self.a)
    }

    /// Formats the RGB channels as `#RRGGBB`.
    pub fn to_hex_rgb(self) -> String {
        format!("#{:02X}{:02X}{:02X}", self.r, self.g, self.b)
    }

    pub fn to_f32_array(self) -> [f32; 4] {
        [
            self.r as f32 / 255.0,
            self.g as f32 / 255.0,
            self.b as f32 / 255.0,
            self.a as f32 / 255.0,
        ]
    }

    pub fn from_f32_array(rgba: [f32; 4]) -> Self {
        let to_u8 = |v: f32| (v.clamp(0.0, 1.0) * 255.0).round() as u8;
        Self::new(
            to_u8(rgba[0]),
            to_u8(rgba[1]),
            to_u8(rgba[2]),
            to_u8(rgba[3]),
        )
    }

    pub const fn to_u8_array(self) -> [u8; 4] {
        [self.r, self.g, self.b, self.a]
    }
}

impl Default for ColorRgba8 {
    fn default() -> Self {
        Self::BLACK
    }
}

/// Link pointing a local [`ColorSwatch`] back to a swatch in an external master library.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SwatchSourceLink {
    pub library_id: ExternalLibraryId,
    pub source_swatch_id: ColorSwatchId,
}

/// A named linked color swatch stored in the project library.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ColorSwatch {
    pub id: ColorSwatchId,
    pub name: String,
    pub color: ColorRgba8,
    #[serde(default)]
    pub source_link: Option<SwatchSourceLink>,
}

/// A color reference that is either an inline literal or linked to a library swatch.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ColorRef {
    Literal(ColorRgba8),
    Swatch(ColorSwatchId),
}

impl ColorRef {
    /// Resolves this color against `swatches`, returning `None` if a linked swatch is missing.
    pub fn try_resolve(self, swatches: &HashMap<ColorSwatchId, ColorSwatch>) -> Option<ColorRgba8> {
        match self {
            Self::Literal(color) => Some(color),
            Self::Swatch(id) => swatches.get(&id).map(|s| s.color),
        }
    }

    /// Resolves this color against `swatches`, falling back to `ColorRgba8::BLACK` if missing.
    pub fn resolve(self, swatches: &HashMap<ColorSwatchId, ColorSwatch>) -> ColorRgba8 {
        self.try_resolve(swatches).unwrap_or(ColorRgba8::BLACK)
    }
}

impl From<ColorRgba8> for ColorRef {
    fn from(value: ColorRgba8) -> Self {
        Self::Literal(value)
    }
}

/// Compositing blend mode supported on layers and instances.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub enum BlendMode {
    #[default]
    Normal,
    Multiply,
    Screen,
    Add,
    Overlay,
    Darken,
    Lighten,
}

/// Global stage and audio settings for a project.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StageSettings {
    pub width: u32,
    pub height: u32,
    pub fps: FrameRate,
    pub background_color: ColorRgba8,
    pub audio_sample_rate: u32,
}

impl Default for StageSettings {
    fn default() -> Self {
        Self {
            width: 1920,
            height: 1080,
            fps: FrameRate::FPS_24,
            background_color: ColorRgba8::WHITE,
            audio_sample_rate: 48_000,
        }
    }
}

/// Descriptive metadata stored in `manifest.json`.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct ProjectMetadata {
    pub title: String,
    pub author: String,
    #[serde(default)]
    pub description: String,
    pub created_at: String,
    pub modified_at: String,
}

/// Metadata for an audio asset embedded in the `.clr` library.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AudioAssetMeta {
    pub id: AudioAssetId,
    pub name: String,
    pub archive_path: String,
    pub format: String,
    pub sample_rate: u32,
    pub channels: u16,
    pub total_samples: u64,
    pub duration_secs: f64,
    pub folder_id: Option<FolderId>,
}

/// Metadata for a raster bitmap asset embedded in the `.clr` library.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BitmapAssetMeta {
    pub id: BitmapAssetId,
    pub name: String,
    pub archive_path: String,
    pub format: String,
    pub width: u32,
    pub height: u32,
    pub folder_id: Option<FolderId>,
}

/// Organizational folder in the project library panel.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LibraryFolder {
    pub id: FolderId,
    pub name: String,
    pub parent_id: Option<FolderId>,
}

/// Reference to an external master `.clr` / `.clrlib` library file for Authortime Sharing.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExternalLibraryRef {
    pub id: ExternalLibraryId,
    pub name: String,
    /// Path to the master library file (relative to the project `.clr` when possible, or absolute).
    pub path: String,
}

/// Project-wide reusable assets, symbols, and linked color swatches.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct Library {
    pub symbols: HashMap<SymbolId, Symbol>,
    pub audio_assets: HashMap<AudioAssetId, AudioAssetMeta>,
    pub bitmap_assets: HashMap<BitmapAssetId, BitmapAssetMeta>,
    pub swatches: HashMap<ColorSwatchId, ColorSwatch>,
    pub folders: Vec<LibraryFolder>,
    #[serde(default)]
    pub external_libraries: Vec<ExternalLibraryRef>,
}

impl Library {
    /// Creates a library populated with a basic starter palette of linked swatches.
    pub fn with_basic_swatches() -> Self {
        let mut swatches = HashMap::new();
        let starter = [
            ("Black", ColorRgba8::BLACK),
            ("White", ColorRgba8::WHITE),
            ("Charcoal", ColorRgba8::new(0x23, 0x27, 0x30, 255)),
            ("Amber Accent", ColorRgba8::new(0xE5, 0x90, 0x4D, 255)),
            ("Crimson", ColorRgba8::new(0xE0, 0x5A, 0x6D, 255)),
            ("Emerald", ColorRgba8::new(0x34, 0xB3, 0x8A, 255)),
            ("Cobalt", ColorRgba8::new(0x4D, 0x8B, 0xE5, 255)),
        ];
        for (name, color) in starter {
            let id = ColorSwatchId::new();
            swatches.insert(
                id,
                ColorSwatch {
                    id,
                    name: name.to_string(),
                    color,
                    source_link: None,
                },
            );
        }

        Self {
            swatches,
            ..Self::default()
        }
    }

    /// Looks up a registered external library reference by ID.
    pub fn external_library(&self, id: ExternalLibraryId) -> Option<&ExternalLibraryRef> {
        self.external_libraries.iter().find(|lib| lib.id == id)
    }

    /// Finds an existing local symbol already linked to `(library_id, source_symbol_id)`.
    pub fn find_linked_symbol(
        &self,
        library_id: ExternalLibraryId,
        source_symbol_id: SymbolId,
    ) -> Option<SymbolId> {
        self.symbols.values().find_map(|s| {
            let link = s.source_link.as_ref()?;
            if link.library_id == library_id && link.source_symbol_id == source_symbol_id {
                Some(s.id)
            } else {
                None
            }
        })
    }

    /// Finds an existing local swatch already linked to `(library_id, source_swatch_id)`.
    pub fn find_linked_swatch(
        &self,
        library_id: ExternalLibraryId,
        source_swatch_id: ColorSwatchId,
    ) -> Option<ColorSwatchId> {
        self.swatches.values().find_map(|sw| {
            let link = sw.source_link.as_ref()?;
            if link.library_id == library_id && link.source_swatch_id == source_swatch_id {
                Some(sw.id)
            } else {
                None
            }
        })
    }
}

/// Virtual camera keyframe on a scene's `CameraTrack`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CameraKeyframe {
    pub position: [f64; 2],
    pub zoom: f64,
    pub rotation: f64,
    pub duration: u32,
    pub tween: Option<TweenConfig>,
}

impl Default for CameraKeyframe {
    fn default() -> Self {
        Self {
            position: [0.0, 0.0],
            zoom: 1.0,
            rotation: 0.0,
            duration: 1,
            tween: None,
        }
    }
}

/// Optional virtual camera track attached to a [`Scene`].
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct CameraTrack {
    pub enabled: bool,
    pub keyframes: BTreeMap<u32, CameraKeyframe>,
}

/// An independent animated scene within a [`Project`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Scene {
    pub id: SceneId,
    pub name: String,
    pub timeline: Timeline,
    pub camera: Option<CameraTrack>,
}

impl Scene {
    /// Creates a new scene with one default normal layer containing a blank keyframe at frame 0.
    pub fn new_default(name: impl Into<String>) -> Self {
        Self {
            id: SceneId::new(),
            name: name.into(),
            timeline: Timeline {
                layers: vec![Layer::new_default("Layer 1")],
            },
            camera: None,
        }
    }
}

/// Root Celari document structure.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Project {
    pub format_version: u32,
    pub metadata: ProjectMetadata,
    pub settings: StageSettings,
    pub library: Library,
    pub scenes: Vec<Scene>,
}

impl Project {
    /// Current `.clr` schema format version.
    pub const CURRENT_FORMAT_VERSION: u32 = 1;

    /// Creates a default 1920x1080, 24 FPS, 48000 Hz project with one scene, one layer,
    /// a blank keyframe at frame 0, and starter color swatches.
    pub fn new_default() -> Self {
        Self {
            format_version: Self::CURRENT_FORMAT_VERSION,
            metadata: ProjectMetadata {
                title: "Untitled".to_string(),
                ..ProjectMetadata::default()
            },
            settings: StageSettings::default(),
            library: Library::with_basic_swatches(),
            scenes: vec![Scene::new_default("Scene 1")],
        }
    }

    /// Looks up a scene by [`SceneId`].
    pub fn scene(&self, id: SceneId) -> Option<&Scene> {
        self.scenes.iter().find(|s| s.id == id)
    }

    /// Looks up a mutable scene by [`SceneId`].
    pub fn scene_mut(&mut self, id: SceneId) -> Option<&mut Scene> {
        self.scenes.iter_mut().find(|s| s.id == id)
    }

    /// Validates invariants across all scenes and symbols in the project.
    pub fn validate_invariants(&self) -> Result<(), ModelError> {
        if self.settings.fps.num == 0 || self.settings.fps.den == 0 {
            return Err(ModelError::InvalidFrameRate {
                num: self.settings.fps.num,
                den: self.settings.fps.den,
            });
        }
        for scene in &self.scenes {
            scene.timeline.validate_invariants()?;
        }
        for symbol in self.library.symbols.values() {
            symbol.timeline.validate_invariants()?;
        }
        Ok(())
    }
}
