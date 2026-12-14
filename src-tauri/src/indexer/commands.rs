use crate::indexer::database::{Database, MediaFilter, MediaItem};
use crate::indexer::scanner::{scan_media_directories, ScanProgress};
use once_cell::sync::Lazy;
use serde::Serialize;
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
