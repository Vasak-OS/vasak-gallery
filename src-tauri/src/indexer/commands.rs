use crate::indexer::database::{Database, GeolocatedItem, MediaFilter, MediaItem};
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
///
/// El agrupamiento es O(n²) (compara todos los hashes contra todos): con una
/// biblioteca grande puede tardar, así que corre en un hilo aparte con
/// `spawn_blocking` y no deja clavada la interfaz mientras tanto.
#[tauri::command]
pub async fn find_duplicate_groups() -> Result<Vec<Vec<MediaItem>>, String> {
    tauri::async_runtime::spawn_blocking(|| find_duplicate_groups_impl(get_db()))
        .await
        .map_err(|e| format!("Error en el hilo de duplicados: {e}"))?
}

/// La lógica de `find_duplicate_groups`, con la base como parámetro para poder
/// probarla sobre una base en memoria sin el singleton global.
pub fn find_duplicate_groups_impl(db: &Database) -> Result<Vec<Vec<MediaItem>>, String> {
    db.duplicate_groups(phash::DEFAULT_THRESHOLD)
        .map_err(|e| format!("Database error: {e}"))
}

/// Manda un archivo a la papelera del sistema —borrado seguro y recuperable, no
/// borrado directo— y lo saca del índice. Reutiliza el crate `trash`, el mismo
/// patrón de borrado seguro que usa el gestor de archivos. La confirmación la
/// pide la interfaz antes de llamar acá.
#[tauri::command]
pub fn delete_to_trash(path: String) -> Result<(), String> {
    delete_to_trash_impl(get_db(), &path)
}

/// La lógica de `delete_to_trash`, con la base como parámetro, separada del
/// comando para probarla sobre una base en memoria y un archivo temporal.
///
/// Sólo se puede mandar a la papelera un archivo que está en el índice: el
/// comando llega del frontend y no debe poder tocar cualquier archivo que el
/// proceso pueda leer. Si la ruta no está indexada, se rechaza.
///
/// Si el archivo ya no está en disco (lo borraron por fuera), no hay nada que
/// mandar a la papelera: sólo se saca el fantasma del índice para que deje de
/// aparecer en la vista. Si no se puede saber si el archivo existe (por ejemplo,
/// la carpeta perdió el permiso de búsqueda), se conserva la fila y se devuelve
/// error: no se borra del índice un archivo que quizás sigue ahí. Si el archivo
/// está y la papelera falla, también se devuelve error y la fila se conserva.
pub fn delete_to_trash_impl(db: &Database, path: &str) -> Result<(), String> {
    let indexed = db
        .get_by_path(path)
        .map_err(|e| format!("Database error: {e}"))?
        .is_some();
    if !indexed {
        return Err(format!("La ruta no está en el índice: {path}"));
    }

    // `try_exists` distingue «no está» (Ok(false)) de «no se pudo averiguar»
    // (Err): `exists()` devuelve `false` también cuando falla el acceso, y eso
    // borraría del índice un archivo que en realidad sigue existiendo. El `?`
    // propaga ese error sin tocar la fila. Con ausencia confirmada (`false`) no
    // hay nada que mandar a la papelera: se sigue y sólo se limpia el fantasma.
    if Path::new(path)
        .try_exists()
        .map_err(|e| format!("No se pudo verificar si el archivo existe: {e}"))?
    {
        trash::delete(path).map_err(|e| format!("No se pudo mover a la papelera: {e}"))?;
    }
    db.remove_by_path(path)
        .map_err(|e| format!("Database error: {e}"))?;
    Ok(())
}

/// Las fotos geolocalizadas del índice, para el mapa: cada una con sus
/// coordenadas en grados decimales. Las fotos sin GPS y los videos no entran.
#[tauri::command]
pub fn geolocated_media() -> Result<Vec<GeolocatedItem>, String> {
    geolocated_media_impl(get_db())
}

/// La lógica de `geolocated_media`, con la base como parámetro para probarla
/// sobre una base en memoria sin el singleton global.
pub fn geolocated_media_impl(db: &Database) -> Result<Vec<GeolocatedItem>, String> {
    db.geolocated().map_err(|e| format!("Database error: {e}"))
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn item(path: &str, created_at: &str) -> MediaItem {
        MediaItem {
            id: 0,
            original_path: path.to_string(),
            thumbnail_path: format!("{path}.thumb"),
            media_type: "image".to_string(),
            created_at: created_at.to_string(),
            file_size: 1,
            rating: None,
            tags: Vec::new(),
        }
    }

    fn sembrar(db: &Database, path: &str, created_at: &str, hash: u64) {
        db.insert_or_update_media(&item(path, created_at)).unwrap();
        db.set_phash(path, hash).unwrap();
    }

    #[test]
    fn los_duplicados_se_agrupan_con_el_umbral_por_omision() {
        let db = Database::in_memory().unwrap();
        sembrar(&db, "/a.jpg", "2024-01-01 10:00:00", 0);
        sembrar(&db, "/b.jpg", "2024-01-02 10:00:00", 0b111); // 3 bits: dentro
        sembrar(&db, "/c.jpg", "2024-01-03 10:00:00", u64::MAX); // lejos

        let grupos = find_duplicate_groups_impl(&db).unwrap();

        assert_eq!(grupos.len(), 1);
        let rutas: Vec<&str> = grupos[0].iter().map(|i| i.original_path.as_str()).collect();
        assert_eq!(rutas, vec!["/b.jpg", "/a.jpg"]);
        assert_eq!(
            grupos.len(),
            db.duplicate_groups(phash::DEFAULT_THRESHOLD).unwrap().len()
        );
    }

    #[test]
    fn sin_duplicados_el_comando_devuelve_una_lista_vacia() {
        let db = Database::in_memory().unwrap();
        sembrar(&db, "/a.jpg", "2024-01-01 10:00:00", 0);
        assert!(find_duplicate_groups_impl(&db).unwrap().is_empty());
    }

    #[test]
    fn mandar_a_la_papelera_saca_el_archivo_y_la_fila_del_indice() {
        let base: PathBuf =
            std::env::temp_dir().join(format!("vasak-gallery-trash-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&base).unwrap();
        // La papelera freedesktop respeta XDG_DATA_HOME: se la manda a la
        // carpeta temporal y no a la del usuario.
        std::env::set_var("XDG_DATA_HOME", base.join("data"));

        let borrar = base.join("borrar.jpg");
        let quedar = base.join("quedar.jpg");
        std::fs::write(&borrar, b"x").unwrap();
        std::fs::write(&quedar, b"y").unwrap();
        let (borrar_s, quedar_s) = (
            borrar.to_string_lossy().to_string(),
            quedar.to_string_lossy().to_string(),
        );
        let db = Database::in_memory().unwrap();
        sembrar(&db, &borrar_s, "2024-01-01 10:00:00", 0);
        sembrar(&db, &quedar_s, "2024-01-02 10:00:00", 0);

        let res = delete_to_trash_impl(&db, &borrar_s);

        let archivo_sigue = borrar.exists();
        let fila_sigue = db.get_by_path(&borrar_s).unwrap().is_some();
        let otra_sigue = db.get_by_path(&quedar_s).unwrap().is_some() && quedar.exists();
        let _ = std::fs::remove_dir_all(&base);
        res.unwrap();
        assert!(!archivo_sigue, "el archivo sigue en su ruta");
        assert!(!fila_sigue, "la fila sigue en el índice");
        assert!(otra_sigue, "se llevó la otra foto");
    }

    #[test]
    fn una_ruta_indexada_sin_archivo_se_limpia_del_indice() {
        let db = Database::in_memory().unwrap();
        let fantasma = "/no/existe/vasak-gallery-fantasma.jpg";
        sembrar(&db, fantasma, "2024-01-01 10:00:00", 0);
        sembrar(&db, "/otra.jpg", "2024-01-02 10:00:00", 0);

        let res = delete_to_trash_impl(&db, fantasma);

        assert!(res.is_ok());
        assert!(db.get_by_path(fantasma).unwrap().is_none());
        assert!(db.get_by_path("/otra.jpg").unwrap().is_some());
    }

    #[cfg(unix)]
    #[test]
    fn si_no_se_puede_verificar_el_archivo_se_conserva_la_fila_y_hay_error() {
        let base =
            std::env::temp_dir().join(format!("vasak-gallery-noverif-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&base).unwrap();
        // Un archivo común hace de «carpeta»: pedir los metadatos de algo adentro
        // da ENOTDIR, que no es «no existe» sino «no se pudo averiguar».
        let archivo = base.join("no-es-carpeta");
        std::fs::write(&archivo, b"x").unwrap();
        let inverificable = archivo.join("foto.jpg").to_string_lossy().to_string();
        let db = Database::in_memory().unwrap();
        sembrar(&db, &inverificable, "2024-01-01 10:00:00", 0);

        let res = delete_to_trash_impl(&db, &inverificable);

        let fila_sigue = db.get_by_path(&inverificable).unwrap().is_some();
        let _ = std::fs::remove_dir_all(&base);
        assert!(res.is_err(), "debía devolver error");
        assert!(fila_sigue, "borró del índice un archivo que quizás existe");
    }

    #[test]
    fn una_ruta_fuera_del_indice_se_rechaza_y_no_toca_el_archivo() {
        let base = std::env::temp_dir().join(format!("vasak-gallery-fuera-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&base).unwrap();
        let ajeno = base.join("ajeno.txt");
        std::fs::write(&ajeno, b"no es de la galeria").unwrap();
        let db = Database::in_memory().unwrap();
        sembrar(&db, "/indexada.jpg", "2024-01-01 10:00:00", 0);

        let res = delete_to_trash_impl(&db, &ajeno.to_string_lossy());

        let sigue = ajeno.exists();
        let _ = std::fs::remove_dir_all(&base);
        assert!(res.is_err());
        assert!(sigue, "borró un archivo que no está en el índice");
        assert_eq!(db.count().unwrap(), 1);
    }

    #[test]
    fn el_comando_del_mapa_devuelve_las_fotos_con_ubicacion_y_deja_afuera_las_otras() {
        let db = Database::in_memory().unwrap();
        db.insert_or_update_media(&item("/con.jpg", "2024-01-01 10:00:00"))
            .unwrap();
        db.insert_or_update_media(&item("/sin.jpg", "2024-01-02 10:00:00"))
            .unwrap();
        db.insert_or_update_media(&item("/sin-comprobar.jpg", "2024-01-03 10:00:00"))
            .unwrap();
        db.set_coordinates(
            "/con.jpg",
            Some(crate::indexer::gps::Coordinates {
                lat: -34.6037,
                lon: -58.3816,
            }),
        )
        .unwrap();
        db.set_coordinates("/sin.jpg", None).unwrap();

        let mapa = geolocated_media_impl(&db).unwrap();

        assert_eq!(mapa.len(), 1);
        assert_eq!(mapa[0].item.original_path, "/con.jpg");
        assert_eq!(mapa[0].lat, -34.6037);
        assert_eq!(mapa[0].lon, -58.3816);
    }
}
