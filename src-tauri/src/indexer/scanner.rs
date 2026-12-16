use crate::indexer::database::{Database, MediaItem};
use crate::indexer::thumbnail::{
    generate_image_thumbnail, generate_video_thumbnail, is_image, is_video,
};
use chrono::Local;
use log::info;
use rayon::prelude::*;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use tauri::{Emitter, Window};
use walkdir::WalkDir;

#[derive(Debug, Clone, serde::Serialize)]
pub struct ScanProgress {
    pub total_found: usize,
    pub processed: usize,
    pub errors: usize,
}

pub fn get_media_directories() -> Vec<PathBuf> {
    let mut dirs_list = Vec::new();

    if let Some(pics_dir) = dirs::picture_dir() {
        if pics_dir.exists() {
            dirs_list.push(pics_dir);
        }
    }

    if let Some(downloads_dir) = dirs::download_dir() {
        if downloads_dir.exists() {
            dirs_list.push(downloads_dir);
        }
    }

    if let Some(home) = dirs::home_dir() {
        for name in ["Videos", "Vídeos", "Vidéos"] {
            let video_dir = home.join(name);
            if video_dir.exists() && !dirs_list.contains(&video_dir) {
                dirs_list.push(video_dir);
            }
        }
    }

    dirs_list
}

fn mtime_datetime(path: &Path) -> String {
    std::fs::metadata(path)
        .and_then(|m| m.modified())
        .map(|t| {
            let dt: chrono::DateTime<Local> = t.into();
            dt.format("%Y-%m-%d %H:%M:%S").to_string()
        })
        .unwrap_or_else(|_| Local::now().format("%Y-%m-%d %H:%M:%S").to_string())
}

/// Convert an EXIF datetime ("YYYY:MM:DD HH:MM:SS") into the DB's sortable
/// "YYYY-MM-DD HH:MM:SS" form.
fn normalize_exif_datetime(value: &str) -> Option<String> {
    let value = value.trim().trim_matches('"').trim();
    let (date, time) = value.split_once(' ')?;
    if date.len() != 10 {
        return None;
    }
    let date = date.replacen(':', "-", 2);
    let time = time.get(..8).unwrap_or(time);
    Some(format!("{date} {time}"))
}

/// Read the capture date from an image's EXIF metadata.
fn read_exif_datetime(path: &Path) -> Option<String> {
    let file = std::fs::File::open(path).ok()?;
    let mut reader = std::io::BufReader::new(file);
    let exif = exif::Reader::new().read_from_container(&mut reader).ok()?;
    for tag in [
        exif::Tag::DateTimeOriginal,
        exif::Tag::DateTimeDigitized,
        exif::Tag::DateTime,
    ] {
        if let Some(field) = exif.get_field(tag, exif::In::PRIMARY) {
            if let Some(dt) = normalize_exif_datetime(&field.display_value().to_string()) {
                return Some(dt);
            }
        }
    }
    None
}

/// Capture date used for the timeline: the EXIF original date for images (so
/// downloaded/copied photos keep their real date), falling back to the file
/// mtime; videos use the mtime.
fn capture_datetime(path: &Path, media_type: &str) -> String {
    if media_type == "image" {
        if let Some(dt) = read_exif_datetime(path) {
            return dt;
        }
    }
    mtime_datetime(path)
}

pub async fn scan_media_directories(
    db: &Database,
    window: &Window,
) -> Result<ScanProgress, String> {
    let media_dirs = get_media_directories();
    info!("Scanning media directories: {:?}", media_dirs);

    // Collect not-yet-indexed media files first (sequential, cheap).
    let mut candidates: Vec<(PathBuf, &'static str)> = Vec::new();
    for dir in &media_dirs {
        for entry in WalkDir::new(dir)
            .follow_links(false) // avoid symlink loops / double scans
            .into_iter()
            .filter_map(|e| e.ok())
            .filter(|e| e.file_type().is_file())
        {
            let path = entry.path();
            let media_type = if is_image(path) {
                "image"
            } else if is_video(path) {
                "video"
            } else {
                continue;
            };
            // Ya indexada: no se rehace la miniatura (lo caro), pero sí se
            // refresca el puntaje y los tags desde el sidecar, que es la fuente
            // de verdad. Así se reflejan las ediciones hechas desde otra app y
            // se pueblan las bases anteriores a esta función. Sin sidecar (o si
            // no se lee) se conserva lo que haya en la cache; un sidecar legible
            // vacío sí limpia. Sólo se escribe si algo cambió.
            if let Ok(Some(existing)) = db.get_by_path(path.to_str().unwrap_or("")) {
                if media_type == "image" {
                    if let Some(meta) = crate::indexer::xmp::read_sidecar(path) {
                        if meta.rating != existing.rating || meta.tags != existing.tags {
                            let key = path.to_str().unwrap_or("");
                            let _ = db.set_rating(key, meta.rating);
                            let _ = db.set_tags(key, &meta.tags);
                        }
                    }
                }
                continue;
            }
            candidates.push((path.to_path_buf(), media_type));
        }
    }

    let total = candidates.len();
    let processed = AtomicUsize::new(0);
    let errors = AtomicUsize::new(0);

    // Generate thumbnails in parallel (CPU/IO bound). DB writes serialise on the
    // connection mutex; progress is emitted throttled to the UI.
    candidates.par_iter().for_each(|(path, media_type)| {
        // Las imágenes traen además su hash perceptual (para agrupar
        // duplicados), calculado de la misma decodificación que la miniatura;
        // los videos no llevan hash.
        let thumbnail_result: Result<(PathBuf, Option<u64>), String> = match *media_type {
            "image" => generate_image_thumbnail(path).map(|fp| (fp.thumbnail_path, Some(fp.phash))),
            "video" => generate_video_thumbnail(path).map(|p| (p, None)),
            _ => return,
        };

        match thumbnail_result {
            Ok((thumbnail_path, phash)) => {
                let file_size = std::fs::metadata(path).map(|m| m.len() as i64).unwrap_or(0);
                // El puntaje y los tags viajan en el sidecar XMP junto a la foto;
                // al indexar una imagen se recuperan de ahí (los videos no llevan).
                let (rating, tags) = if *media_type == "image" {
                    match crate::indexer::xmp::read_sidecar(path) {
                        Some(meta) => (meta.rating, meta.tags),
                        None => (None, Vec::new()),
                    }
                } else {
                    (None, Vec::new())
                };
                let item = MediaItem {
                    id: 0,
                    original_path: path.to_string_lossy().to_string(),
                    thumbnail_path: thumbnail_path.to_string_lossy().to_string(),
                    media_type: media_type.to_string(),
                    created_at: capture_datetime(path, media_type),
                    file_size,
                    rating,
                    tags,
                };
                if let Err(e) = db.insert_or_update_media(&item) {
                    info!("Error inserting media item: {}", e);
                    errors.fetch_add(1, Ordering::Relaxed);
                } else if let Some(ph) = phash {
                    // El hash va en un UPDATE aparte, después del alta: la fila
                    // ya existe por la ruta y así no hay que meterlo en el upsert
                    // (que concilia puntaje y tags del sidecar). Un fallo acá
                    // sólo deja la imagen sin agrupar por duplicados, no rompe el
                    // escaneo.
                    if let Err(e) = db.set_phash(&item.original_path, ph) {
                        info!("Error saving perceptual hash: {}", e);
                    }
                }
            }
            Err(e) => {
                info!("Skipped {:?}: {}", path.file_name().unwrap_or_default(), e);
                errors.fetch_add(1, Ordering::Relaxed);
            }
        }

        let done = processed.fetch_add(1, Ordering::Relaxed) + 1;
        if done.is_multiple_of(10) || done == total {
            let _ = window.emit(
                "scan_progress",
                ScanProgress {
                    total_found: total,
                    processed: done,
                    errors: errors.load(Ordering::Relaxed),
                },
            );
        }
    });

    Ok(ScanProgress {
        total_found: total,
        processed: processed.load(Ordering::Relaxed),
        errors: errors.load(Ordering::Relaxed),
    })
}
