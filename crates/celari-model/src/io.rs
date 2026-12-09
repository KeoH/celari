use std::collections::HashMap;
use std::fs::File;
use std::io::{BufReader, BufWriter, Read, Write};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipArchive, ZipWriter};

use crate::elements::Symbol;
use crate::error::ModelError;
use crate::ids::{AudioAssetId, BitmapAssetId, ColorSwatchId, SceneId, SymbolId};
use crate::project::{
    AudioAssetMeta, BitmapAssetMeta, ColorSwatch, ExternalLibraryRef, Library, LibraryFolder,
    Project, ProjectMetadata, Scene, StageSettings,
};

/// In-memory raw byte store for embedded audio and bitmap assets.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AssetStore {
    pub audio: HashMap<AudioAssetId, Vec<u8>>,
    pub images: HashMap<BitmapAssetId, Vec<u8>>,
}

impl AssetStore {
    pub fn new() -> Self {
        Self::default()
    }
}

#[derive(Debug, Serialize, Deserialize)]
struct SceneManifestEntry {
    id: SceneId,
    name: String,
    file: String,
}

#[derive(Debug, Serialize, Deserialize)]
struct ProjectManifest {
    format_version: u32,
    metadata: ProjectMetadata,
    settings: StageSettings,
    scenes: Vec<SceneManifestEntry>,
}

#[derive(Debug, Serialize, Deserialize)]
struct SymbolManifestEntry {
    id: SymbolId,
    name: String,
    file: String,
}

#[derive(Debug, Serialize, Deserialize)]
struct LibraryManifest {
    symbols: Vec<SymbolManifestEntry>,
    audio_assets: HashMap<AudioAssetId, AudioAssetMeta>,
    bitmap_assets: HashMap<BitmapAssetId, BitmapAssetMeta>,
    swatches: HashMap<ColorSwatchId, ColorSwatch>,
    folders: Vec<LibraryFolder>,
    #[serde(default)]
    external_libraries: Vec<ExternalLibraryRef>,
}

/// Computes the temporary path `<path>.clr.tmp` (or `<stem>.clr.tmp` if ending in `.clr`).
fn temp_path_for(path: &Path) -> PathBuf {
    let s = path.to_string_lossy();
    if s.ends_with(".clr") {
        PathBuf::from(format!("{s}.tmp"))
    } else {
        PathBuf::from(format!("{s}.clr.tmp"))
    }
}

fn normalize_asset_path(prefix: &str, archive_path: &str, fallback_name: String) -> String {
    let trimmed = archive_path.trim_start_matches('/');
    if trimmed.starts_with(prefix) && !trimmed.contains("..") {
        trimmed.to_string()
    } else {
        format!("{prefix}{fallback_name}")
    }
}

/// Atomically saves a [`Project`] and its [`AssetStore`] to a `.clr` ZIP archive.
///
/// Writes to a `.clr.tmp` sibling file first, flushes, and performs `std::fs::rename`.
/// JSON manifests and scenes use `Deflate`; embedded audio and image payloads use `Stored`.
pub fn save_project(
    path: &Path,
    project: &Project,
    assets: &AssetStore,
) -> Result<(), ModelError> {
    project.validate_invariants()?;

    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent)?;
    }

    let tmp_path = temp_path_for(path);
    let write_res = write_clr_zip(&tmp_path, project, assets);
    if let Err(err) = write_res {
        let _ = std::fs::remove_file(&tmp_path);
        return Err(err);
    }

    std::fs::rename(&tmp_path, path)?;
    Ok(())
}

fn write_clr_zip(path: &Path, project: &Project, assets: &AssetStore) -> Result<(), ModelError> {
    let file = File::create(path)?;
    let writer = BufWriter::new(file);
    let mut zip = ZipWriter::new(writer);

    let deflate_opts =
        SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
    let stored_opts = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);

    // 1. Scenes
    let mut scene_entries = Vec::with_capacity(project.scenes.len());
    for (idx, scene) in project.scenes.iter().enumerate() {
        let file_path = format!("scenes/scene_{:03}_{}.json", idx + 1, scene.id);
        scene_entries.push(SceneManifestEntry {
            id: scene.id,
            name: scene.name.clone(),
            file: file_path.clone(),
        });
        zip.start_file(&file_path, deflate_opts)?;
        serde_json::to_writer(&mut zip, scene)?;
    }

    // 2. Manifest
    let manifest = ProjectManifest {
        format_version: project.format_version,
        metadata: project.metadata.clone(),
        settings: project.settings.clone(),
        scenes: scene_entries,
    };
    zip.start_file("manifest.json", deflate_opts)?;
    serde_json::to_writer(&mut zip, &manifest)?;

    // 3. Symbols + Library manifest
    let mut symbol_ids: Vec<SymbolId> = project.library.symbols.keys().copied().collect();
    symbol_ids.sort();
    let mut symbol_entries = Vec::with_capacity(symbol_ids.len());
    for sym_id in symbol_ids {
        let sym = &project.library.symbols[&sym_id];
        let file_path = format!("symbols/sym_{sym_id}.json");
        symbol_entries.push(SymbolManifestEntry {
            id: sym.id,
            name: sym.name.clone(),
            file: file_path.clone(),
        });
        zip.start_file(&file_path, deflate_opts)?;
        serde_json::to_writer(&mut zip, sym)?;
    }

    let library_manifest = LibraryManifest {
        symbols: symbol_entries,
        audio_assets: project.library.audio_assets.clone(),
        bitmap_assets: project.library.bitmap_assets.clone(),
        swatches: project.library.swatches.clone(),
        folders: project.library.folders.clone(),
        external_libraries: project.library.external_libraries.clone(),
    };
    zip.start_file("library.json", deflate_opts)?;
    serde_json::to_writer(&mut zip, &library_manifest)?;

    // 4. Embedded binary assets (Stored without re-compression)
    let mut audio_ids: Vec<AudioAssetId> = project.library.audio_assets.keys().copied().collect();
    audio_ids.sort();
    for id in audio_ids {
        if let Some(bytes) = assets.audio.get(&id) {
            let meta = &project.library.audio_assets[&id];
            let entry_path =
                normalize_asset_path("assets/audio/", &meta.archive_path, format!("{id}.bin"));
            zip.start_file(&entry_path, stored_opts)?;
            zip.write_all(bytes)?;
        }
    }

    let mut bitmap_ids: Vec<BitmapAssetId> = project.library.bitmap_assets.keys().copied().collect();
    bitmap_ids.sort();
    for id in bitmap_ids {
        if let Some(bytes) = assets.images.get(&id) {
            let meta = &project.library.bitmap_assets[&id];
            let entry_path =
                normalize_asset_path("assets/images/", &meta.archive_path, format!("{id}.bin"));
            zip.start_file(&entry_path, stored_opts)?;
            zip.write_all(bytes)?;
        }
    }

    let writer = zip.finish()?;
    let file = writer.into_inner().map_err(|e| e.into_error())?;
    file.sync_all()?;
    Ok(())
}

/// Loads a `.clr` project archive, validating `format_version` and timeline invariants.
pub fn load_project(path: &Path) -> Result<(Project, AssetStore), ModelError> {
    let file = File::open(path)?;
    let reader = BufReader::new(file);
    let mut zip = ZipArchive::new(reader)?;

    // 1. Read and validate manifest.json first.
    let manifest: ProjectManifest = read_json_entry(&mut zip, "manifest.json")?;
    if manifest.format_version == 0 || manifest.format_version > Project::CURRENT_FORMAT_VERSION {
        return Err(ModelError::UnsupportedFormatVersion {
            found: manifest.format_version,
            max_supported: Project::CURRENT_FORMAT_VERSION,
        });
    }

    // 2. Read library.json and referenced symbols.
    let lib_manifest: LibraryManifest = read_json_entry(&mut zip, "library.json")?;
    let mut symbols = HashMap::with_capacity(lib_manifest.symbols.len());
    for entry in &lib_manifest.symbols {
        let symbol: Symbol = read_json_entry(&mut zip, &entry.file)?;
        symbols.insert(symbol.id, symbol);
    }

    // 3. Read scenes in manifest order.
    let mut scenes = Vec::with_capacity(manifest.scenes.len());
    for entry in &manifest.scenes {
        let scene: Scene = read_json_entry(&mut zip, &entry.file)?;
        scenes.push(scene);
    }

    // 4. Read embedded audio and bitmap payloads into AssetStore.
    let mut assets = AssetStore::new();
    for (&id, meta) in &lib_manifest.audio_assets {
        let entry_path =
            normalize_asset_path("assets/audio/", &meta.archive_path, format!("{id}.bin"));
        if let Some(bytes) = read_optional_bytes(&mut zip, &entry_path)? {
            assets.audio.insert(id, bytes);
        }
    }
    for (&id, meta) in &lib_manifest.bitmap_assets {
        let entry_path =
            normalize_asset_path("assets/images/", &meta.archive_path, format!("{id}.bin"));
        if let Some(bytes) = read_optional_bytes(&mut zip, &entry_path)? {
            assets.images.insert(id, bytes);
        }
    }

    let project = Project {
        format_version: manifest.format_version,
        metadata: manifest.metadata,
        settings: manifest.settings,
        library: Library {
            symbols,
            audio_assets: lib_manifest.audio_assets,
            bitmap_assets: lib_manifest.bitmap_assets,
            swatches: lib_manifest.swatches,
            folders: lib_manifest.folders,
            external_libraries: lib_manifest.external_libraries,
        },
        scenes,
    };
    project.validate_invariants()?;
    Ok((project, assets))
}

/// Writes an atomic crash-recovery snapshot into `recovery_dir`.
pub fn write_recovery_snapshot(
    recovery_dir: &Path,
    project_name: &str,
    project: &Project,
    assets: &AssetStore,
) -> Result<PathBuf, ModelError> {
    std::fs::create_dir_all(recovery_dir)?;
    let sanitized: String = project_name
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect();
    let stem = if sanitized.is_empty() {
        "untitled"
    } else {
        sanitized.as_str()
    };
    let target = recovery_dir.join(format!("{stem}_recovery.clr"));
    save_project(&target, project, assets)?;
    Ok(target)
}

/// Saves only the project's [`Library`] (symbols, swatches, bitmaps, audio, folders) into a
/// standalone master library `.clrlib` (or `.clr`) archive with a single lightweight blank scene.
pub fn save_library_master(
    path: &Path,
    project: &Project,
    assets: &AssetStore,
) -> Result<(), ModelError> {
    let master_project = Project {
        format_version: Project::CURRENT_FORMAT_VERSION,
        metadata: project.metadata.clone(),
        settings: project.settings.clone(),
        library: project.library.clone(),
        scenes: vec![Scene::new_default("Library Master")],
    };
    save_project(path, &master_project, assets)
}

/// Computes a portable relative path from `project_file`'s parent directory to `library_file`
/// when possible, falling back to the absolute path.
pub fn make_relative_library_path(project_file: Option<&Path>, library_file: &Path) -> String {
    let abs_lib = std::fs::canonicalize(library_file).unwrap_or_else(|_| library_file.to_path_buf());
    if let Some(proj_dir) = project_file.and_then(|p| p.parent()) {
        let abs_dir = std::fs::canonicalize(proj_dir).unwrap_or_else(|_| proj_dir.to_path_buf());
        if let Some(rel) = relative_path_between(&abs_dir, &abs_lib) {
            return rel.to_string_lossy().replace('\\', "/");
        }
    }
    abs_lib.to_string_lossy().replace('\\', "/")
}

/// Resolves a stored external library path (relative to `project_file`'s parent directory, or absolute).
pub fn resolve_library_path(project_file: Option<&Path>, stored_path: &str) -> PathBuf {
    let p = PathBuf::from(stored_path);
    if p.is_absolute() {
        return p;
    }
    if let Some(proj_dir) = project_file.and_then(|pf| pf.parent()) {
        return proj_dir.join(&p);
    }
    p
}

fn relative_path_between(base_dir: &Path, target: &Path) -> Option<PathBuf> {
    let base_comps: Vec<_> = base_dir.components().collect();
    let target_comps: Vec<_> = target.components().collect();
    if base_comps.is_empty() || target_comps.is_empty() || base_comps[0] != target_comps[0] {
        return None;
    }
    let mut common = 0usize;
    while common < base_comps.len()
        && common < target_comps.len()
        && base_comps[common] == target_comps[common]
    {
        common += 1;
    }
    let mut out = PathBuf::new();
    for _ in common..base_comps.len() {
        out.push("..");
    }
    for comp in &target_comps[common..] {
        out.push(comp.as_os_str());
    }
    Some(out)
}

fn read_json_entry<T: for<'de> Deserialize<'de>>(
    zip: &mut ZipArchive<BufReader<File>>,
    name: &str,
) -> Result<T, ModelError> {
    let file = zip.by_name(name).map_err(|err| match err {
        zip::result::ZipError::FileNotFound => ModelError::MissingArchiveEntry(name.to_string()),
        other => ModelError::Zip(other),
    })?;
    let parsed = serde_json::from_reader(file)?;
    Ok(parsed)
}

fn read_optional_bytes(
    zip: &mut ZipArchive<BufReader<File>>,
    name: &str,
) -> Result<Option<Vec<u8>>, ModelError> {
    match zip.by_name(name) {
        Ok(mut file) => {
            let mut buf = Vec::with_capacity(file.size() as usize);
            file.read_to_end(&mut buf)?;
            Ok(Some(buf))
        }
        Err(zip::result::ZipError::FileNotFound) => Ok(None),
        Err(err) => Err(ModelError::Zip(err)),
    }
}
