use crate::indexer::database::{Database, MediaItem};
use crate::indexer::gps::{self, Coordinates};
use crate::indexer::phash::is_reliable;
use crate::indexer::thumbnail::{
    generate_image_thumbnail, generate_image_thumbnail_in, generate_video_thumbnail, is_image,
    is_video,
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

/// La firma barata de un archivo para detectar una edición in situ: su fecha de
/// modificación (en nanosegundos desde el epoch) y su tamaño. No lee el
/// contenido —sólo un `stat`—, así que comparar la firma guardada con la del
/// disco cuesta casi nada en cada escaneo. Dos ediciones que dejaran el mismo
/// mtime y el mismo tamaño no se distinguirían, pero una edición real cambia al
/// menos el mtime. `None` si no se pueden leer los metadatos del archivo.
fn file_signature(path: &Path) -> Option<(i64, i64)> {
    let meta = std::fs::metadata(path).ok()?;
    let size = meta.len() as i64;
    let mtime = meta
        .modified()
        .ok()?
        .duration_since(std::time::UNIX_EPOCH)
        // Un mtime anterior al epoch (raro) no puede dar una duración: se trata
        // como 0, un valor estable que igual detecta cambios por el tamaño o por
        // un mtime posterior.
        .map_or(0, |d| i64::try_from(d.as_nanos()).unwrap_or(i64::MAX));
    Some((mtime, size))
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

/// Lee la fecha de captura de un EXIF ya parseado.
fn exif_datetime(exif: &exif::Exif) -> Option<String> {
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

/// Lee de una sola pasada por el EXIF de una imagen lo que la galería saca de
/// ahí: la fecha de captura y la ubicación GPS. Abrir el contenedor una vez
/// evita recorrer el archivo dos veces. Cualquiera de las dos puede faltar
/// (`None`) sin que eso sea un error.
///
/// Devuelve `None` cuando no se pudo leer el archivo: ni abrirlo (no está, un
/// permiso o un montaje caído) ni leerlo entero si un error de E/S lo corta a
/// mitad. Eso no es lo mismo que una imagen legible sin GPS, y por eso se
/// distingue —el que llama deja el GPS pendiente en vez de marcarlo comprobado.
/// Una imagen que sí se lee pero no trae EXIF legible da `Some((None, None))`:
/// no hay GPS, pero ya está comprobada.
fn read_image_exif(path: &Path) -> Option<(Option<String>, Option<Coordinates>)> {
    let file = std::fs::File::open(path).ok()?;
    read_image_exif_from_file(file)
}

/// Lo mismo que [`read_image_exif`] pero sobre un archivo ya abierto, para no
/// abrirlo dos veces cuando quien llama ya tuvo que abrirlo (el relleno lo abre
/// como guarda).
///
/// `None` sólo si un error de E/S corta la lectura del archivo (un montaje que
/// se cae a mitad, por ejemplo): queda pendiente. Que el EXIF esté ausente o sea
/// inválido no es un fallo de E/S —es «sin GPS»— y da `Some((None, None))`, que
/// marca la imagen comprobada.
fn read_image_exif_from_file(file: std::fs::File) -> Option<(Option<String>, Option<Coordinates>)> {
    let mut reader = std::io::BufReader::new(file);
    match exif::Reader::new().read_from_container(&mut reader) {
        Ok(exif) => Some((exif_datetime(&exif), gps::read_coordinates(&exif))),
        Err(exif::Error::Io(_)) => None,
        Err(_) => Some((None, None)),
    }
}

/// La fecha de captura para la línea de tiempo: la del EXIF (así una foto
/// descargada o copiada conserva su fecha real), con respaldo en el mtime del
/// archivo.
fn capture_datetime(exif_datetime: Option<String>, path: &Path) -> String {
    exif_datetime.unwrap_or_else(|| mtime_datetime(path))
}

/// Refresca el puntaje y los tags de una imagen ya indexada desde su sidecar
/// XMP —la fuente de verdad, que viaja con la foto—, sin tocar la miniatura. Es
/// lo barato que se hace en cada escaneo para una foto que no cambió: así una
/// edición de puntaje/tags hecha desde otra app se refleja aunque la imagen en sí
/// no se reindexe. Sin sidecar (o si no se lee) se conserva lo que haya en la
/// cache; sólo se escribe si algo cambió. Los videos no llevan sidecar.
fn refresh_sidecar(db: &Database, path: &Path, media_type: &str, existing: &MediaItem) {
    if media_type != "image" {
        return;
    }
    if let Some(meta) = crate::indexer::xmp::read_sidecar(path) {
        if meta.rating != existing.rating || meta.tags != existing.tags {
            let key = path.to_str().unwrap_or("");
            let _ = db.set_rating(key, meta.rating);
            let _ = db.set_tags(key, &meta.tags);
        }
    }
}

/// Decide qué hacer con un archivo ya descubierto frente al índice, comparando
/// la firma del disco (mtime+size) con la guardada, y devuelve si hay que
/// (re)procesarlo (generar miniatura, hash, metadatos). Centraliza la regla de
/// invalidación por firma —lo que arregla la edición in situ— en una función
/// testeable sin un escaneo real.
///
/// - **No indexado** → `true`: es nuevo, va a la cola de procesamiento.
/// - **Firma guardada igual a la del disco** → `false`: no cambió; sólo se
///   refresca el sidecar (barato).
/// - **Sin firma guardada** (`mtime` NULL, fila anterior a esta función) →
///   `false`: se rellena la firma con la del disco y se conserva lo ya derivado,
///   sin reprocesar; así una biblioteca grande no se reindexa entera de golpe al
///   actualizar. Una edición in situ hecha *antes* de esta función no se detecta
///   —queda como estaba—; desde acá en adelante sí.
/// - **Firma distinta** → `true`: la foto se editó in situ; se invalida su
///   miniatura cacheada (por ruta, no por contenido) y se reencola para
///   reprocesarla entera y que nada quede a medias.
/// - **No se puede leer la firma del disco** (archivo inaccesible un momento) →
///   `false`: no se reprocesa a ciegas; se refresca el sidecar y se reintenta en
///   el próximo escaneo.
fn reconcile_entry(
    db: &Database,
    path: &Path,
    media_type: &str,
    thumbnails_dir: Option<&Path>,
) -> bool {
    let key = path.to_str().unwrap_or("");
    let Ok(Some((existing, stored_mtime))) = db.entry_with_mtime(key) else {
        // No indexado (o error de lectura): tratarlo como nuevo. Un error de base
        // real se vuelve a ver al insertar, donde se cuenta como error del escaneo.
        return true;
    };
    let Some((cur_mtime, cur_size)) = file_signature(path) else {
        // No se pudo leer la firma: no decidir a ciegas, refrescar el sidecar.
        refresh_sidecar(db, path, media_type, &existing);
        return false;
    };
    match stored_mtime {
        Some(mtime) if mtime == cur_mtime && existing.file_size == cur_size => {
            // Sin cambios: sólo el refresco barato del sidecar.
            refresh_sidecar(db, path, media_type, &existing);
            false
        }
        None => {
            // Relleno de la firma de una fila vieja, sin reprocesar.
            let _ = db.set_signature(key, cur_mtime, cur_size);
            refresh_sidecar(db, path, media_type, &existing);
            false
        }
        _ => {
            // Firma distinta: edición in situ. Hay que regenerar la miniatura, que
            // se cachea por ruta y sin esto se devolvería la vieja.
            if let Some(dir) = thumbnails_dir {
                let _ = crate::indexer::thumbnail::remove_cached_thumbnail(path, dir);
            }
            true
        }
    }
}

pub async fn scan_media_directories(
    db: &Database,
    window: &Window,
) -> Result<ScanProgress, String> {
    let media_dirs = get_media_directories();
    info!("Scanning media directories: {:?}", media_dirs);

    // La carpeta de miniaturas se resuelve una vez: la usan la invalidación por
    // firma (abajo) y el relleno de hashes (al final).
    let thumbnails_dir = crate::indexer::thumbnail::get_thumbnails_dir().ok();

    // Collect the media files that need (re)processing first (sequential, cheap).
    // Una ruta ya vista no se saltea sin más: se compara su firma (mtime+size)
    // con la del disco. Si no cambió, se la refresca barato y se sigue; si se
    // editó in situ, se la reencola para reindexarla; las anteriores a la firma
    // se rellenan. Todo eso vive en `reconcile_entry`.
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
            if reconcile_entry(db, path, media_type, thumbnails_dir.as_deref()) {
                candidates.push((path.to_path_buf(), media_type));
            }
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
                // La firma (mtime+size) de un solo `stat`: el tamaño va en la
                // fila y, tras el alta, se guarda la firma completa para detectar
                // una futura edición in situ de esta ruta.
                let signature = file_signature(path);
                let file_size = signature.map(|(_, size)| size).unwrap_or(0);
                // De las imágenes se lee el EXIF una sola vez: de ahí salen la
                // fecha de captura y la ubicación GPS. Los videos no llevan EXIF.
                // `gps` queda en `None` sólo si la imagen se volvió ilegible entre
                // la miniatura y acá: en ese caso no se marca comprobada (se
                // reintenta), a diferencia de una imagen legible sin GPS, que sí.
                let mut exif_dt = None;
                let mut gps: Option<Option<Coordinates>> = None;
                if *media_type == "image" {
                    if let Some((dt, coords)) = read_image_exif(path) {
                        exif_dt = dt;
                        gps = Some(coords);
                    }
                }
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
                    created_at: capture_datetime(exif_dt, path),
                    file_size,
                    rating,
                    tags,
                };
                if let Err(e) = db.insert_or_update_media(&item) {
                    info!("Error inserting media item: {}", e);
                    errors.fetch_add(1, Ordering::Relaxed);
                } else {
                    // La firma del archivo queda guardada junto a la fila (la
                    // ruta ya existe tras el alta): es lo que el próximo escaneo
                    // compara para saber si la foto se editó in situ. Un `stat`
                    // fallido deja la firma sin guardar, y la foto se reconsidera
                    // en el próximo escaneo.
                    if let Some((mtime, size)) = signature {
                        if let Err(e) = db.set_signature(&item.original_path, mtime, size) {
                            info!("Error saving file signature: {}", e);
                        }
                    }
                    // La ubicación va en un UPDATE aparte, después del alta (la
                    // fila ya existe por la ruta). Se guarda para toda imagen que
                    // se pudo leer —con coordenadas o sin ellas—, lo que de paso
                    // la marca como comprobada para que el relleno no la vuelva a
                    // leer. Si no se pudo abrir (`gps` es `None`), se deja
                    // pendiente: el próximo escaneo la reintenta.
                    if let Some(coords) = gps {
                        if let Err(e) = db.set_coordinates(&item.original_path, coords) {
                            info!("Error saving GPS coordinates: {}", e);
                        }
                    }
                    // El hash también va en un UPDATE aparte: así no hay que
                    // meterlo en el upsert (que concilia puntaje y tags del
                    // sidecar). Un fallo acá sólo deja la imagen sin agrupar por
                    // duplicados, no rompe el escaneo. No se guarda el hash de una
                    // imagen casi plana: no sirve para agrupar y junta cosas que
                    // no tienen relación.
                    if let Some(ph) = phash {
                        if is_reliable(ph) {
                            if let Err(e) = db.set_phash(&item.original_path, ph) {
                                info!("Error saving perceptual hash: {}", e);
                            }
                        }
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

    // Las imágenes que ya estaban en el índice se saltearon arriba (el
    // `continue`), así que las anteriores a esta versión no pasaron por el
    // cálculo del hash. Se les completa ahora, una vez, para que la detección de
    // duplicados valga también sobre una biblioteca ya armada.
    if let Some(dir) = &thumbnails_dir {
        backfill_missing_phash(db, dir);
    }

    // Lo mismo con la ubicación GPS: las imágenes que ya estaban en el índice no
    // pasaron por la lectura del EXIF, así que se les lee ahora, una vez, para
    // que el mapa valga también sobre una biblioteca ya armada.
    backfill_missing_gps(db);

    Ok(ScanProgress {
        total_found: total,
        processed: processed.load(Ordering::Relaxed),
        errors: errors.load(Ordering::Relaxed),
    })
}

/// Les calcula el hash perceptual a las imágenes indexadas que todavía no lo
/// tienen (bibliotecas anteriores a la columna `phash`, o rutas que el escáner
/// salteó por estar ya indexadas). Se hace una sola vez: después quedan con
/// hash y no vuelven a entrar. La miniatura ya existe en cache, así que
/// calcularlo es barato. Una imagen cuyo original ya no está se saltea, y una
/// con hash poco fiable (casi plana) no se guarda. `thumbnails_dir` se recibe
/// como parámetro para poder probar la función sobre una carpeta temporal.
pub fn backfill_missing_phash(db: &Database, thumbnails_dir: &Path) {
    let missing = match db.images_missing_phash() {
        Ok(paths) => paths,
        Err(e) => {
            info!("No se pudieron leer las imágenes sin hash: {}", e);
            return;
        }
    };
    for path in missing {
        if !Path::new(&path).exists() {
            continue;
        }
        if let Ok(fp) = generate_image_thumbnail_in(Path::new(&path), thumbnails_dir) {
            if is_reliable(fp.phash) {
                let _ = db.set_phash(&path, fp.phash);
            }
        }
    }
}

/// Les lee la ubicación GPS a las imágenes indexadas que todavía no se
/// comprobaron (bibliotecas anteriores a las columnas de GPS, o rutas que el
/// escáner salteó por estar ya indexadas). Se hace una sola vez: después quedan
/// marcadas —con coordenadas o sin ellas— y no vuelven a entrar. Una imagen cuyo
/// archivo no se puede abrir —no está, o un permiso o un montaje caído— se
/// saltea sin marcarla: sólo se comprueba lo que se pudo abrir, para no dejar
/// marcado como «sin ubicación» un archivo que en realidad estaba fuera de
/// alcance un momento; volverá a intentarse en el próximo escaneo.
pub fn backfill_missing_gps(db: &Database) {
    let missing = match db.images_missing_gps() {
        Ok(paths) => paths,
        Err(e) => {
            info!("No se pudieron leer las imágenes sin ubicación: {}", e);
            return;
        }
    };
    for path in missing {
        // Se abre acá, una vez, y se reusa ese mismo archivo para leer el EXIF:
        // así se separa «no se pudo abrir» (se saltea, queda pendiente) de «se
        // abrió, sin EXIF de GPS» (se marca comprobado), sin una segunda apertura
        // que podría fallar en el medio. `exists()` no alcanzaría: da `false`
        // también ante un error de acceso, y no distingue los dos casos.
        let Ok(file) = std::fs::File::open(&path) else {
            continue;
        };
        // Un error de E/S leyendo el EXIF también deja la fila pendiente: se
        // reintenta en el próximo escaneo, no se marca comprobada.
        let Some((_, coords)) = read_image_exif_from_file(file) else {
            continue;
        };
        if let Err(e) = db.set_coordinates(&path, coords) {
            info!("Error guardando la ubicación en el relleno: {}", e);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{DynamicImage, ImageBuffer, Rgb};

    struct Temp(PathBuf);

    impl Temp {
        fn new(name: &str) -> Self {
            let dir = std::env::temp_dir().join(format!(
                "vasak-gallery-scan-{}-{}",
                name,
                std::process::id()
            ));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            Temp(dir)
        }
    }

    impl Drop for Temp {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    /// Imagen con bandas de brillo (hash fiable); `fase` la desplaza para
    /// tener una distinta.
    fn guardar(dir: &Path, name: &str, plana: bool, fase: f32) -> PathBuf {
        let img = ImageBuffer::from_fn(320, 240, |x, y| {
            let v = if plana {
                90
            } else {
                let t = x as f32 / 320.0 * 9.0 + fase + (y as f32 / 240.0) * 2.0;
                (128.0 + 100.0 * t.sin()) as u8
            };
            Rgb([v, v, v])
        });
        let path = dir.join(name);
        DynamicImage::ImageRgb8(img).save(&path).unwrap();
        path
    }

    fn alta(db: &Database, path: &Path, media_type: &str) {
        let ruta = path.to_string_lossy().to_string();
        db.insert_or_update_media(&MediaItem {
            id: 0,
            original_path: ruta.clone(),
            thumbnail_path: format!("{ruta}.thumb"),
            media_type: media_type.to_string(),
            created_at: "2024-01-01 10:00:00".to_string(),
            file_size: 1,
            rating: None,
            tags: Vec::new(),
        })
        .unwrap();
    }

    #[test]
    fn el_relleno_calcula_el_hash_de_las_imagenes_ya_indexadas() {
        let tmp = Temp::new("relleno");
        let a = guardar(&tmp.0, "a.png", false, 0.0);
        let copia = tmp.0.join("copia.png");
        std::fs::copy(&a, &copia).unwrap();
        let db = Database::in_memory().unwrap();
        alta(&db, &a, "image");
        alta(&db, &copia, "image");
        assert_eq!(db.images_missing_phash().unwrap().len(), 2);

        backfill_missing_phash(&db, &tmp.0.join("t"));

        assert!(db.images_missing_phash().unwrap().is_empty());
        let grupos = db
            .duplicate_groups(crate::indexer::phash::DEFAULT_THRESHOLD)
            .unwrap();
        assert_eq!(grupos.len(), 1);
        assert_eq!(grupos[0].len(), 2);
    }

    #[test]
    fn el_relleno_saltea_la_ruta_cuyo_archivo_no_existe() {
        let tmp = Temp::new("fantasma");
        let real = guardar(&tmp.0, "real.png", false, 0.0);
        let fantasma = tmp.0.join("fantasma.png");
        let db = Database::in_memory().unwrap();
        alta(&db, &real, "image");
        alta(&db, &fantasma, "image");

        backfill_missing_phash(&db, &tmp.0.join("t"));

        assert_eq!(
            db.images_missing_phash().unwrap(),
            vec![fantasma.to_string_lossy().to_string()]
        );
    }

    #[test]
    fn el_relleno_no_guarda_el_hash_de_una_imagen_plana() {
        let tmp = Temp::new("plana");
        let plana = guardar(&tmp.0, "plana.png", true, 0.0);
        let db = Database::in_memory().unwrap();
        alta(&db, &plana, "image");

        backfill_missing_phash(&db, &tmp.0.join("t"));

        // Sigue pendiente: su hash no es fiable y no se guardó.
        assert_eq!(db.images_missing_phash().unwrap().len(), 1);
    }

    #[test]
    fn el_relleno_ignora_los_videos_y_las_imagenes_ilegibles() {
        let tmp = Temp::new("videos");
        let video = tmp.0.join("v.mp4");
        std::fs::write(&video, b"video").unwrap();
        let rota = tmp.0.join("rota.png");
        std::fs::write(&rota, b"no es una imagen").unwrap();
        let db = Database::in_memory().unwrap();
        alta(&db, &video, "video");
        alta(&db, &rota, "image");

        backfill_missing_phash(&db, &tmp.0.join("t"));

        assert_eq!(db.images_missing_phash().unwrap().len(), 1);
    }

    #[test]
    fn el_relleno_no_agrupa_imagenes_distintas() {
        let tmp = Temp::new("distintas");
        let a = guardar(&tmp.0, "a.png", false, 0.0);
        let b = guardar(&tmp.0, "b.png", false, 2.0);
        let db = Database::in_memory().unwrap();
        alta(&db, &a, "image");
        alta(&db, &b, "image");

        backfill_missing_phash(&db, &tmp.0.join("t"));

        assert!(db.images_missing_phash().unwrap().is_empty());
        assert!(db
            .duplicate_groups(crate::indexer::phash::DEFAULT_THRESHOLD)
            .unwrap()
            .is_empty());
    }

    #[test]
    fn el_relleno_saltea_el_original_borrado_aunque_quede_su_miniatura_en_cache() {
        let tmp = Temp::new("cache-huerfana");
        let a = guardar(&tmp.0, "a.png", false, 0.0);
        let thumbs = tmp.0.join("t");
        generate_image_thumbnail_in(&a, &thumbs).unwrap();
        std::fs::remove_file(&a).unwrap();
        let db = Database::in_memory().unwrap();
        alta(&db, &a, "image");

        backfill_missing_phash(&db, &thumbs);

        assert_eq!(db.images_missing_phash().unwrap().len(), 1);
    }

    const FIXTURE_GPS: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/gps-sample.jpg");

    #[test]
    fn el_relleno_de_gps_completa_la_ubicacion_de_las_imagenes_ya_indexadas() {
        let tmp = Temp::new("gps-relleno");
        let con_gps = tmp.0.join("con-gps.jpg");
        std::fs::copy(FIXTURE_GPS, &con_gps).unwrap();
        let sin_gps = guardar(&tmp.0, "sin-gps.png", false, 0.0);
        let db = Database::in_memory().unwrap();
        alta(&db, &con_gps, "image");
        alta(&db, &sin_gps, "image");

        backfill_missing_gps(&db);

        let mapa = db.geolocated().unwrap();
        assert_eq!(mapa.len(), 1);
        assert_eq!(mapa[0].item.original_path, con_gps.to_string_lossy());
        assert!((mapa[0].lat - -34.6037).abs() < 1e-4);
        assert!((mapa[0].lon - -58.3816).abs() < 1e-4);
        // Las dos quedaron comprobadas: la que no tiene GPS no se vuelve a abrir.
        assert!(db.images_missing_gps().unwrap().is_empty());
    }

    #[test]
    fn el_relleno_de_gps_saltea_el_archivo_que_no_existe_sin_marcarlo() {
        let tmp = Temp::new("gps-fantasma");
        let real = tmp.0.join("real.jpg");
        std::fs::copy(FIXTURE_GPS, &real).unwrap();
        let fantasma = tmp.0.join("fantasma.jpg");
        let db = Database::in_memory().unwrap();
        alta(&db, &real, "image");
        alta(&db, &fantasma, "image");

        backfill_missing_gps(&db);

        assert_eq!(
            db.images_missing_gps().unwrap(),
            vec![fantasma.to_string_lossy().to_string()]
        );
        assert_eq!(db.geolocated().unwrap().len(), 1);
    }

    #[cfg(unix)]
    #[test]
    fn el_relleno_de_gps_deja_pendiente_el_archivo_que_no_se_puede_abrir() {
        use std::os::unix::fs::PermissionsExt;

        let tmp = Temp::new("gps-sin-permiso");
        let bloqueada = tmp.0.join("bloqueada.jpg");
        std::fs::copy(FIXTURE_GPS, &bloqueada).unwrap();
        std::fs::set_permissions(&bloqueada, std::fs::Permissions::from_mode(0o000)).unwrap();
        // Como root (o con CAP_DAC_OVERRIDE) el permiso no impide abrirlo: sin un
        // fallo de apertura real la prueba no dice nada, así que se saltea.
        if std::fs::File::open(&bloqueada).is_ok() {
            return;
        }
        let db = Database::in_memory().unwrap();
        alta(&db, &bloqueada, "image");

        backfill_missing_gps(&db);

        // No se pudo abrir: no es «sin GPS», queda pendiente para reintentar.
        assert_eq!(
            db.images_missing_gps().unwrap(),
            vec![bloqueada.to_string_lossy().to_string()]
        );
        // Y lo que no cambia con el permiso: al devolvérselo se completa.
        std::fs::set_permissions(&bloqueada, std::fs::Permissions::from_mode(0o644)).unwrap();
        backfill_missing_gps(&db);
        assert!(db.images_missing_gps().unwrap().is_empty());
        assert_eq!(db.geolocated().unwrap().len(), 1);
    }

    #[test]
    fn el_relleno_de_gps_ignora_los_videos() {
        let tmp = Temp::new("gps-video");
        let video = tmp.0.join("clip.mp4");
        std::fs::copy(FIXTURE_GPS, &video).unwrap();
        let db = Database::in_memory().unwrap();
        alta(&db, &video, "video");

        backfill_missing_gps(&db);

        assert!(db.geolocated().unwrap().is_empty());
    }

    // --- Invalidación por firma (mtime + size) ------------------------------

    /// Indexa `path` como lo haría el escaneo: fila con el tamaño real del disco
    /// y la firma (mtime, size) guardada. Devuelve la firma guardada.
    fn indexar_con_firma(db: &Database, path: &Path) -> (i64, i64) {
        let (mtime, size) = file_signature(path).unwrap();
        let ruta = path.to_string_lossy().to_string();
        db.insert_or_update_media(&MediaItem {
            id: 0,
            original_path: ruta.clone(),
            thumbnail_path: format!("{ruta}.thumb"),
            media_type: "image".to_string(),
            created_at: "2024-01-01 10:00:00".to_string(),
            file_size: size,
            rating: None,
            tags: Vec::new(),
        })
        .unwrap();
        db.set_signature(&ruta, mtime, size).unwrap();
        (mtime, size)
    }

    fn mtime_guardado(db: &Database, path: &Path) -> Option<i64> {
        db.entry_with_mtime(path.to_str().unwrap())
            .unwrap()
            .unwrap()
            .1
    }

    #[test]
    fn una_foto_no_indexada_se_encola_para_procesar() {
        let tmp = Temp::new("firma-nueva");
        let db = Database::in_memory().unwrap();
        let foto = guardar(&tmp.0, "a.png", false, 0.0);

        assert!(reconcile_entry(&db, &foto, "image", None));
    }

    #[test]
    fn una_foto_sin_cambios_no_se_reprocesa() {
        let tmp = Temp::new("firma-igual");
        let db = Database::in_memory().unwrap();
        let foto = guardar(&tmp.0, "a.png", false, 0.0);
        let firma = indexar_con_firma(&db, &foto);

        assert!(!reconcile_entry(&db, &foto, "image", None));

        // Y la firma guardada queda intacta.
        assert_eq!(mtime_guardado(&db, &foto), Some(firma.0));
    }

    #[test]
    fn una_edicion_in_situ_que_cambia_el_tamano_se_reindexa() {
        let tmp = Temp::new("firma-size");
        let db = Database::in_memory().unwrap();
        let foto = guardar(&tmp.0, "a.png", false, 0.0);
        indexar_con_firma(&db, &foto);

        // Misma ruta, contenido distinto y de otro tamaño.
        guardar(&tmp.0, "a.png", true, 0.0);

        assert!(reconcile_entry(&db, &foto, "image", None));
    }

    #[test]
    fn una_edicion_in_situ_que_solo_cambia_el_tamano_se_reindexa() {
        let tmp = Temp::new("firma-solo-size");
        let db = Database::in_memory().unwrap();
        let foto = guardar(&tmp.0, "a.png", false, 0.0);
        let (mtime, size) = indexar_con_firma(&db, &foto);

        // El mtime guardado coincide con el del disco; sólo el tamaño guardado
        // difiere (como si el archivo hubiera cambiado de tamaño y conservado el
        // mtime).
        db.set_signature(foto.to_str().unwrap(), mtime, size + 1)
            .unwrap();

        assert!(reconcile_entry(&db, &foto, "image", None));
    }

    #[test]
    fn una_edicion_in_situ_que_solo_cambia_el_mtime_se_reindexa() {
        let tmp = Temp::new("firma-mtime");
        let db = Database::in_memory().unwrap();
        let foto = guardar(&tmp.0, "a.png", false, 0.0);
        let (mtime, size) = indexar_con_firma(&db, &foto);

        // Mismo contenido y mismo tamaño, pero con un mtime posterior.
        let archivo = std::fs::OpenOptions::new().write(true).open(&foto).unwrap();
        let despues = std::time::SystemTime::UNIX_EPOCH
            + std::time::Duration::from_nanos(mtime as u64)
            + std::time::Duration::from_secs(60);
        archivo.set_modified(despues).unwrap();
        drop(archivo);
        let (nuevo_mtime, nuevo_size) = file_signature(&foto).unwrap();
        assert_ne!(nuevo_mtime, mtime);
        assert_eq!(nuevo_size, size);

        assert!(reconcile_entry(&db, &foto, "image", None));
    }

    #[test]
    fn una_firma_distinta_invalida_la_miniatura_cacheada() {
        let tmp = Temp::new("firma-invalida-cache");
        let thumbs = tmp.0.join("thumbs");
        std::fs::create_dir_all(&thumbs).unwrap();
        let db = Database::in_memory().unwrap();
        let foto = guardar(&tmp.0, "a.png", false, 0.0);
        indexar_con_firma(&db, &foto);
        let miniatura = crate::indexer::thumbnail::thumbnail_path_for(&foto, &thumbs);
        std::fs::write(&miniatura, b"vieja").unwrap();

        guardar(&tmp.0, "a.png", true, 0.0);
        assert!(reconcile_entry(&db, &foto, "image", Some(&thumbs)));

        assert!(!miniatura.exists(), "la miniatura vieja debe borrarse");
    }

    #[test]
    fn una_foto_sin_cambios_conserva_su_miniatura_cacheada() {
        let tmp = Temp::new("firma-conserva-cache");
        let thumbs = tmp.0.join("thumbs");
        std::fs::create_dir_all(&thumbs).unwrap();
        let db = Database::in_memory().unwrap();
        let foto = guardar(&tmp.0, "a.png", false, 0.0);
        indexar_con_firma(&db, &foto);
        let miniatura = crate::indexer::thumbnail::thumbnail_path_for(&foto, &thumbs);
        std::fs::write(&miniatura, b"vigente").unwrap();

        assert!(!reconcile_entry(&db, &foto, "image", Some(&thumbs)));

        assert!(miniatura.exists());
    }

    #[test]
    fn una_fila_sin_firma_se_rellena_sin_reprocesar() {
        let tmp = Temp::new("firma-backfill");
        let db = Database::in_memory().unwrap();
        let foto = guardar(&tmp.0, "a.png", false, 0.0);
        // Fila anterior a la columna: indexada pero con mtime NULL.
        alta(&db, &foto, "image");
        assert_eq!(mtime_guardado(&db, &foto), None);

        assert!(!reconcile_entry(&db, &foto, "image", None));

        let (mtime, size) = file_signature(&foto).unwrap();
        let (fila, guardado) = db
            .entry_with_mtime(foto.to_str().unwrap())
            .unwrap()
            .unwrap();
        assert_eq!(guardado, Some(mtime));
        assert_eq!(fila.file_size, size);
        // Con la firma ya guardada, el siguiente escaneo tampoco reprocesa.
        assert!(!reconcile_entry(&db, &foto, "image", None));
    }

    #[test]
    fn una_fila_sin_firma_no_borra_la_miniatura_ni_se_reprocesa() {
        let tmp = Temp::new("firma-backfill-cache");
        let thumbs = tmp.0.join("thumbs");
        std::fs::create_dir_all(&thumbs).unwrap();
        let db = Database::in_memory().unwrap();
        let foto = guardar(&tmp.0, "a.png", false, 0.0);
        alta(&db, &foto, "image");
        let miniatura = crate::indexer::thumbnail::thumbnail_path_for(&foto, &thumbs);
        std::fs::write(&miniatura, b"vigente").unwrap();

        assert!(!reconcile_entry(&db, &foto, "image", Some(&thumbs)));

        assert!(miniatura.exists());
    }

    #[test]
    fn si_no_se_puede_leer_la_firma_del_disco_no_se_reprocesa() {
        let tmp = Temp::new("firma-ilegible");
        let db = Database::in_memory().unwrap();
        // Fila presente, archivo inexistente en disco.
        let fantasma = tmp.0.join("fantasma.png");
        alta(&db, &fantasma, "image");

        assert!(!reconcile_entry(&db, &fantasma, "image", None));
        // No inventa una firma.
        assert_eq!(mtime_guardado(&db, &fantasma), None);
    }

    #[test]
    fn dos_mtimes_anteriores_al_epoch_distintos_se_detectan_como_cambio() {
        let tmp = Temp::new("firma-pre-epoch");
        let db = Database::in_memory().unwrap();
        let foto = guardar(&tmp.0, "a.png", false, 0.0);
        let fijar = |segundos: u64| {
            let f = std::fs::OpenOptions::new().write(true).open(&foto).unwrap();
            f.set_modified(std::time::UNIX_EPOCH - std::time::Duration::from_secs(segundos))
        };
        if fijar(2).is_err() {
            eprintln!("el FS de pruebas no admite mtimes anteriores al epoch: se omite");
            return;
        }
        let (mtime, _) = indexar_con_firma(&db, &foto);
        assert!(mtime < 0, "el mtime pre-epoch se guarda con signo");

        // Mismo tamaño, un segundo más cerca del epoch (también anterior).
        fijar(1).unwrap();

        assert!(reconcile_entry(&db, &foto, "image", None));
    }

    #[test]
    fn si_falla_invalidar_la_miniatura_la_foto_queda_pendiente() {
        let tmp = Temp::new("firma-invalidar-falla");
        let thumbs = tmp.0.join("thumbs");
        let db = Database::in_memory().unwrap();
        let foto = guardar(&tmp.0, "a.png", false, 0.0);
        indexar_con_firma(&db, &foto);
        // Un directorio donde va la miniatura: remove_file falla (no es NotFound).
        let miniatura = crate::indexer::thumbnail::thumbnail_path_for(&foto, &thumbs);
        std::fs::create_dir_all(&miniatura).unwrap();

        guardar(&tmp.0, "a.png", true, 0.0);

        assert!(!reconcile_entry(&db, &foto, "image", Some(&thumbs)));
    }
}
