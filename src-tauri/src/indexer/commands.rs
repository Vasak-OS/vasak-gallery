use crate::indexer::database::{Database, MediaFilter, MediaItem};
use crate::indexer::phash;
use crate::indexer::scanner::{scan_media_directories, ScanProgress};
use crate::indexer::xmp::{self, normalize_tags};
use once_cell::sync::Lazy;
use serde::Serialize;
use std::path::Path;
use tauri::Emitter;

#[derive(Debug, Serialize, Clone)]
pub struct ScanResponse {
    pub total_found: usize,
    pub processed: usize,
    pub errors: usize,
}

impl From<ScanProgress> for ScanResponse {
    fn from(progress: ScanProgress) -> Self {
        ScanResponse {
            total_found: progress.total_found,
            processed: progress.processed,
            errors: progress.errors,
        }
    }
}

static DB: Lazy<Database> = Lazy::new(|| Database::new().expect("Failed to initialize database"));

fn get_db() -> &'static Database {
    &DB
}

#[tauri::command]
pub fn scan_media(window: tauri::Window) -> Result<(), String> {
    tauri::async_runtime::spawn(async move {
        let db = get_db();
        match scan_media_directories(db, &window).await {
            Ok(progress) => {
                let _ = window.emit("scan_completed", ScanResponse::from(progress));
            }
            Err(e) => {
                eprintln!("Scan error: {}", e);
            }
        }
    });
    Ok(())
}

#[tauri::command]
pub fn search_media(filter: MediaFilter) -> Result<Vec<MediaItem>, String> {
    let db = get_db();
    db.search(&filter)
        .map_err(|e| format!("Database error: {}", e))
}

#[tauri::command]
pub fn list_folders() -> Result<Vec<String>, String> {
    let db = get_db();
    db.distinct_folders()
        .map_err(|e| format!("Database error: {}", e))
}

/// Fija el puntaje (0–5) de una imagen. Escribe el sidecar XMP mergeando con
/// los tags que ya tuviera el archivo —para que poner estrellas no borre las
/// etiquetas existentes— y refleja el puntaje en la cache del índice.
#[tauri::command]
pub fn set_rating(path: String, rating: Option<u8>) -> Result<(), String> {
    if let Some(value) = rating {
        if value > 5 {
            return Err(format!("El puntaje debe estar entre 0 y 5, llegó {value}"));
        }
    }

    let image_path = Path::new(&path);
    // Un sidecar ilegible no se pisa: se distingue de «no hay sidecar», que sí
    // arranca de un documento vacío.
    let mut meta = xmp::read_sidecar_result(image_path)
        .map_err(|e| format!("No se pudo leer el sidecar XMP: {e}"))?
        .unwrap_or_default();
    meta.rating = rating;
    xmp::write_sidecar(image_path, &meta)
        .map_err(|e| format!("No se pudo escribir el sidecar XMP: {e}"))?;

    get_db()
        .set_rating(&path, rating)
        .map_err(|e| format!("Database error: {e}"))?;
    Ok(())
}

/// Fija las etiquetas de una imagen. Normaliza (recorta, descarta vacíos, quita
/// duplicados), escribe el sidecar XMP mergeando con el puntaje que ya tuviera
/// el archivo —para que etiquetar no borre las estrellas— y actualiza la cache.
#[tauri::command]
pub fn set_tags(path: String, tags: Vec<String>) -> Result<(), String> {
    let tags = normalize_tags(tags);

    let image_path = Path::new(&path);
    // Un sidecar ilegible no se pisa (ver set_rating).
    let mut meta = xmp::read_sidecar_result(image_path)
        .map_err(|e| format!("No se pudo leer el sidecar XMP: {e}"))?
        .unwrap_or_default();
    meta.tags = tags.clone();
    xmp::write_sidecar(image_path, &meta)
        .map_err(|e| format!("No se pudo escribir el sidecar XMP: {e}"))?;

    get_db()
        .set_tags(&path, &tags)
        .map_err(|e| format!("Database error: {e}"))?;
    Ok(())
}

/// Los grupos de candidatos a duplicado del índice: imágenes con hash
/// perceptual parecido, agrupadas. Cada grupo trae dos o más fotos; la vista de
/// duplicados las muestra para que la persona elija cuáles descartar.
#[tauri::command]
pub fn find_duplicate_groups() -> Result<Vec<Vec<MediaItem>>, String> {
    let db = get_db();
    db.duplicate_groups(phash::DEFAULT_THRESHOLD)
        .map_err(|e| format!("Database error: {e}"))
}

/// Manda un archivo a la papelera del sistema —borrado seguro y recuperable, no
/// borrado directo— y lo saca del índice. Reutiliza el crate `trash`, el mismo
/// patrón de borrado seguro que usa el gestor de archivos. La confirmación la
/// pide la interfaz antes de llamar acá.
#[tauri::command]
pub fn delete_to_trash(path: String) -> Result<(), String> {
    trash::delete(&path).map_err(|e| format!("No se pudo mover a la papelera: {e}"))?;
    get_db()
        .remove_by_path(&path)
        .map_err(|e| format!("Database error: {e}"))?;
    Ok(())
}

#[tauri::command]
pub fn clear_cache() -> Result<String, String> {
    let db = get_db();

    db.clear_all()
        .map_err(|e| format!("Database error: {}", e))?;

    if let Ok(thumbnails_dir) = crate::indexer::thumbnail::get_thumbnails_dir() {
        if thumbnails_dir.exists() {
            std::fs::remove_dir_all(&thumbnails_dir)
                .map_err(|e| format!("Error removing thumbnails directory: {}", e))?;
        }
    }

    Ok("Cache cleared successfully".to_string())
}
