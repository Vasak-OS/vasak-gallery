//! Importación de media desde una tarjeta, una cámara o una carpeta.
//!
//! En Linux una tarjeta y una cámara se montan como carpetas (en `/run/media`,
//! o un montaje MTP del portal), así que para el importador los tres orígenes
//! son lo mismo: un directorio de origen que se recorre. La importación **copia**
//! —nunca mueve— a una carpeta nueva dentro de la biblioteca, agrupa los archivos
//! por hora de captura, saltea lo que ya está indexado y no sobrescribe nunca.
//! El reindexado de lo copiado lo hace quien llama con el escaneo existente
//! (`scanner::scan_directories`), apuntado sólo a la carpeta nueva.
//!
//! ## Deduplicación por contenido
//!
//! «Saltar lo que ya está indexado» se decide por el contenido, no por el nombre
//! ni por la ruta: un archivo de origen se saltea si ya hay en el índice un
//! archivo **idéntico byte a byte** (reimportar la misma tarjeta no vuelve a
//! copiar las fotos que ya entraron, aunque el nombre o la carpeta cambien). Para
//! no abrir y hashear toda la biblioteca, sólo se comparan los archivos del
//! índice que miden lo mismo que algún archivo de origen (`paths_with_file_sizes`):
//! dos archivos de distinto tamaño no pueden ser idénticos. El hash es de la
//! sesión —se calcula igual en los dos lados dentro de la misma corrida—, así que
//! no hace falta que sea estable entre versiones ni persistirlo. Dos archivos de
//! origen idénticos entre sí también deduplican: el segundo se saltea.

use crate::indexer::database::Database;
use crate::indexer::scanner::capture_datetime_for;
use crate::indexer::thumbnail::{is_image, is_video};
use chrono::NaiveDateTime;
use std::collections::hash_map::DefaultHasher;
use std::collections::HashSet;
use std::ffi::OsStr;
use std::fs;
use std::hash::Hasher;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

/// Cuántos tamaños se consultan por lote contra el índice. SQLite limita las
/// variables ligadas de una sentencia (999 por omisión), así que los tamaños
/// distintos se trocean en lotes bien por debajo de ese tope.
const SIZE_QUERY_CHUNK: usize = 400;

/// El resultado de una importación: la carpeta nueva creada y el recuento de lo
/// que pasó con cada archivo de origen.
#[derive(Debug, Clone, serde::Serialize)]
pub struct ImportOutcome {
    /// La carpeta nueva de la biblioteca donde se copió todo. Es lo que el que
    /// llama reindexa al terminar.
    pub destination: PathBuf,
    /// Archivos copiados (nuevos para la biblioteca).
    pub copied: usize,
    /// Archivos salteados por estar ya indexados (idénticos a algo del índice o a
    /// otro archivo ya copiado en esta misma corrida).
    pub skipped: usize,
    /// Archivos que no se pudieron leer o copiar.
    pub errors: usize,
}

/// La carpeta de la biblioteca donde aterrizan las importaciones: la carpeta de
/// imágenes del sistema (que el escaneo ya recorre), con respaldo en
/// `~/Pictures`. Se elige una de las carpetas fijas que escanea la galería para
/// que lo importado aparezca también en los escaneos futuros, no sólo en el
/// reindexado puntual del final.
pub fn default_library_root() -> Result<PathBuf, String> {
    dirs::picture_dir()
        .or_else(|| dirs::home_dir().map(|h| h.join("Pictures")))
        .ok_or_else(|| "No se pudo determinar la carpeta de imágenes".to_string())
}

/// Importa la media de `source` a una carpeta nueva dentro de `library_root`.
/// Resuelve un nombre de carpeta libre (sellado con la fecha de la importación) y
/// delega en [`import_into`]. No reindexa: eso queda para quien llama.
pub fn import_media(
    db: &Database,
    source: &Path,
    library_root: &Path,
) -> Result<ImportOutcome, String> {
    let destination = unique_destination(library_root);
    import_into(db, source, &destination)
}

/// Importa y, acto seguido, reindexa SÓLO la carpeta recién copiada reusando el
/// núcleo del escaneo (`scanner::scan_paths`), que saltea por firma lo que ya
/// estaba indexado. Es lo que corre el comando: se parametriza `thumbnails_dir`
/// y el sumidero de progreso —en vez de resolver la cache y emitir a una
/// `Window` acá adentro— para poder probar la importación entera (copia +
/// reindexado) sobre carpetas temporales, sin una ventana real. Devuelve el
/// recuento de la copia; el reindexado sólo actualiza el índice. Un fallo del
/// reindexado no revierte lo ya copiado: se propaga para avisarlo.
pub fn import_and_reindex(
    db: &Database,
    source: &Path,
    library_root: &Path,
    thumbnails_dir: Option<&Path>,
    on_progress: impl Fn(&crate::indexer::scanner::ScanProgress) + Sync,
) -> Result<ImportOutcome, String> {
    let mut outcome = import_media(db, source, library_root)?;
    let reindex = crate::indexer::scanner::scan_paths(
        db,
        std::slice::from_ref(&outcome.destination),
        thumbnails_dir,
        on_progress,
    )?;
    // Un archivo que se copió bien pero que el reindexado no pudo indexar (por
    // ejemplo si la carpeta de miniaturas no se puede escribir) cuenta como error
    // de la importación: si no, se avisaría «todo salió bien» mientras esa foto no
    // quedó en la galería.
    outcome.errors += reindex.errors;
    Ok(outcome)
}

/// El núcleo de la importación, con el destino ya decidido (para poder probarlo
/// sobre carpetas temporales deterministas). Recorre `source`, saltea lo ya
/// indexado por contenido, agrupa por hora de captura y copia a `destination`
/// sin sobrescribir. La carpeta `destination` y sus subcarpetas por hora se
/// crean a demanda, sólo si hay algo que copiar.
pub fn import_into(
    db: &Database,
    source: &Path,
    destination: &Path,
) -> Result<ImportOutcome, String> {
    if !source.is_dir() {
        return Err(format!(
            "El origen no es una carpeta accesible: {}",
            source.display()
        ));
    }

    // Instantánea de los candidatos ANTES de copiar nada: así, aunque el destino
    // caiga dentro de la biblioteca, el recorrido nunca ve los archivos que esta
    // misma importación va creando. `discovery_errors` cuenta lo que no se pudo ni
    // descubrir (una subcarpeta ilegible, un archivo de media sin metadatos).
    let (candidates, discovery_errors) = collect_candidates(source);

    // Conjunto de deduplicación: (tamaño, hash de contenido) de los archivos del
    // índice que miden lo mismo que algún candidato. Se le suman los hashes de lo
    // que se va copiando, para que dos orígenes idénticos no se dupliquen.
    let mut seen = library_signatures(db, &candidates)?;

    let mut outcome = ImportOutcome {
        destination: destination.to_path_buf(),
        copied: 0,
        skipped: 0,
        errors: discovery_errors,
    };

    for (path, media_type, size) in &candidates {
        let Ok(hash) = content_hash(path) else {
            outcome.errors += 1;
            continue;
        };
        if seen.contains(&(*size, hash)) {
            outcome.skipped += 1;
            continue;
        }

        let bucket = hour_bucket(&capture_datetime_for(path, media_type));
        let dir = destination.join(&bucket);
        if fs::create_dir_all(&dir).is_err() {
            outcome.errors += 1;
            continue;
        }
        let file_name = path.file_name().unwrap_or_else(|| OsStr::new("archivo"));
        match copy_no_overwrite(path, &dir, file_name) {
            Ok((_, copied_size, copied_hash)) => {
                // Se marca como visto la firma de los bytes REALMENTE copiados —no
                // la del original leído arriba—, por si el origen cambió entre que
                // se hasheó y que se copió: así un origen idéntico posterior se
                // saltea sólo si en la biblioteca quedó de verdad una copia igual.
                // Sólo se marca lo copiado, para que un fallo de copia no haga
                // saltear un candidato idéntico posterior.
                seen.insert((copied_size, copied_hash));
                outcome.copied += 1;
            }
            Err(_) => outcome.errors += 1,
        }
    }

    Ok(outcome)
}

/// Los archivos de media bajo `source` (imágenes y videos), con su tipo y su
/// tamaño, y cuántos NO se pudieron descubrir: una subcarpeta ilegible (un error
/// del recorrido) o un archivo de media cuyos metadatos no se leen. Esos se
/// cuentan para que un import incompleto no reporte cero errores, en vez de
/// omitirse en silencio. Un archivo que no es media no es un error: simplemente
/// no se importa. No sigue enlaces simbólicos (evita bucles y dobles conteos).
fn collect_candidates(source: &Path) -> (Vec<(PathBuf, &'static str, i64)>, usize) {
    let mut candidates = Vec::new();
    let mut errors = 0usize;
    for entry in walkdir::WalkDir::new(source).follow_links(false) {
        let entry = match entry {
            Ok(entry) => entry,
            // El recorrido no pudo entrar a algo (una subcarpeta sin permiso): se
            // cuenta como error, no se descarta callado.
            Err(_) => {
                errors += 1;
                continue;
            }
        };
        if !entry.file_type().is_file() {
            continue;
        }
        let path = entry.path();
        let media_type = if is_image(path) {
            "image"
        } else if is_video(path) {
            "video"
        } else {
            continue;
        };
        let meta = match path.metadata() {
            Ok(meta) => meta,
            // Un archivo de media que sí se descubrió pero cuyos metadatos no se
            // leen cuenta como error (no se sabe su tamaño ni se puede deduplicar).
            Err(_) => {
                errors += 1;
                continue;
            }
        };
        candidates.push((path.to_path_buf(), media_type, meta.len() as i64));
    }
    (candidates, errors)
}

/// Arma el conjunto `(tamaño, hash)` de los archivos del índice que podrían ser
/// idénticos a algún candidato: los que comparten tamaño. Se consultan los
/// tamaños distintos en lotes acotados y se hashea una sola vez cada archivo del
/// índice que coincide. Un archivo del índice que ya no está en disco se omite
/// (no puede deduplicar contra algo que no está).
fn library_signatures(
    db: &Database,
    candidates: &[(PathBuf, &'static str, i64)],
) -> Result<HashSet<(i64, u64)>, String> {
    let mut sizes: Vec<i64> = candidates.iter().map(|(_, _, size)| *size).collect();
    sizes.sort_unstable();
    sizes.dedup();

    let mut seen: HashSet<(i64, u64)> = HashSet::new();
    for chunk in sizes.chunks(SIZE_QUERY_CHUNK) {
        let paths = db
            .paths_with_file_sizes(chunk)
            .map_err(|e| format!("Error de base de datos: {e}"))?;
        for path in paths {
            let path = PathBuf::from(path);
            if let (Ok(meta), Ok(hash)) = (path.metadata(), content_hash(&path)) {
                seen.insert((meta.len() as i64, hash));
            }
        }
    }
    Ok(seen)
}

/// El hash de contenido de un archivo, leído en bloques para no cargarlo entero
/// en memoria. Es un hash de sesión (`DefaultHasher`): sólo se compara contra
/// otros calculados en la misma corrida, nunca se persiste, así que no importa
/// que no sea estable entre versiones de Rust. Alimentar los bytes por bloques da
/// el mismo resultado que alimentarlos de una sola vez.
fn content_hash(path: &Path) -> std::io::Result<u64> {
    let mut file = fs::File::open(path)?;
    let mut hasher = DefaultHasher::new();
    let mut buf = [0u8; 65536];
    loop {
        let read = file.read(&mut buf)?;
        if read == 0 {
            break;
        }
        hasher.write(&buf[..read]);
    }
    Ok(hasher.finish())
}

/// La subcarpeta por hora donde cae un archivo, derivada de su fecha de captura
/// (`YYYY-MM-DD HH:MM:SS`): `YYYY-MM-DD HH`, así una tarde de fotos queda en una
/// carpeta por hora. Una fecha que no se puede interpretar cae en `sin-fecha`
/// para no perder el archivo.
fn hour_bucket(capture_datetime: &str) -> String {
    match NaiveDateTime::parse_from_str(capture_datetime, "%Y-%m-%d %H:%M:%S") {
        Ok(dt) => dt.format("%Y-%m-%d %H").to_string(),
        Err(_) => "sin-fecha".to_string(),
    }
}

/// Copia `src` dentro de `dir` sin sobrescribir jamás un archivo que ya esté
/// ahí. Abre el destino con `create_new` (falla si existe) en vez de
/// `fs::copy` (que pisaría): si el nombre está tomado, prueba `nombre (1).ext`,
/// `nombre (2).ext`, … hasta encontrar uno libre. Conserva la fecha de
/// modificación del original, de la que el escaneo deriva la fecha de un video.
///
/// Devuelve la ruta escrita y la firma `(tamaño, hash)` de los bytes **realmente
/// copiados** —calculada en la misma pasada que la copia—, para que quien llama
/// registre en la deduplicación lo que quedó en disco y no lo que leyó antes del
/// original (que pudo cambiar entre medio). Si la copia se corta a mitad, borra
/// el archivo parcial que `create_new` dejó: así el reindexado no recibe un medio
/// truncado.
fn copy_no_overwrite(
    src: &Path,
    dir: &Path,
    file_name: &OsStr,
) -> std::io::Result<(PathBuf, i64, u64)> {
    let stem = Path::new(file_name)
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    let ext = Path::new(file_name)
        .extension()
        .map(|e| format!(".{}", e.to_string_lossy()))
        .unwrap_or_default();

    let mut attempt = 0usize;
    loop {
        let candidate = if attempt == 0 {
            dir.join(file_name)
        } else {
            dir.join(format!("{stem} ({attempt}){ext}"))
        };
        match fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&candidate)
        {
            Ok(mut out) => match write_and_hash(src, &mut out) {
                Ok((size, hash)) => {
                    if let Ok(modified) = src.metadata().and_then(|m| m.modified()) {
                        let _ = out.set_modified(modified);
                    }
                    return Ok((candidate, size, hash));
                }
                Err(e) => {
                    // La copia quedó a medias: se borra el archivo parcial que
                    // `create_new` ya creó (mejor esfuerzo), para no dejar un medio
                    // truncado que el reindexado tomaría por bueno.
                    drop(out);
                    let _ = fs::remove_file(&candidate);
                    return Err(e);
                }
            },
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => attempt += 1,
            Err(e) => return Err(e),
        }
    }
}

/// Copia el contenido de `src` a `out` en bloques y, en la misma pasada, lo
/// hashea y cuenta los bytes. Devuelve `(tamaño, hash)` de lo escrito, para que
/// la firma de deduplicación corresponda a los bytes que quedaron en el destino.
fn write_and_hash(src: &Path, out: &mut fs::File) -> std::io::Result<(i64, u64)> {
    let mut input = fs::File::open(src)?;
    let mut hasher = DefaultHasher::new();
    let mut buf = [0u8; 65536];
    let mut total: i64 = 0;
    loop {
        let read = input.read(&mut buf)?;
        if read == 0 {
            break;
        }
        out.write_all(&buf[..read])?;
        hasher.write(&buf[..read]);
        total += read as i64;
    }
    Ok((total, hasher.finish()))
}

/// Un nombre de carpeta libre dentro de `library_root`, sellado con la fecha de
/// la importación (`Importado YYYY-MM-DD HH-MM-SS`). Si ya existiera —dos
/// importaciones en el mismo segundo—, agrega un sufijo `(n)`. No crea la
/// carpeta: eso lo hace la copia a demanda.
fn unique_destination(library_root: &Path) -> PathBuf {
    let base = format!(
        "Importado {}",
        chrono::Local::now().format("%Y-%m-%d %H-%M-%S")
    );
    let mut destination = library_root.join(&base);
    let mut n = 1;
    while destination.exists() {
        destination = library_root.join(format!("{base} ({n})"));
        n += 1;
    }
    destination
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::indexer::database::MediaItem;
    use chrono::TimeZone;
    use std::time::SystemTime;

    struct Temp(PathBuf);

    impl Temp {
        fn new(name: &str) -> Self {
            let dir = std::env::temp_dir().join(format!(
                "vasak-gallery-import-{}-{}",
                name,
                std::process::id()
            ));
            let _ = fs::remove_dir_all(&dir);
            fs::create_dir_all(&dir).unwrap();
            Temp(dir)
        }
    }

    impl Drop for Temp {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    /// Escribe un archivo (creando las carpetas) y le fija el mtime a una hora
    /// local conocida: los videos agrupan por mtime, así se controla la carpeta
    /// sin depender de EXIF.
    fn escribir(path: &Path, contenido: &[u8], (y, mo, d, h, mi): (i32, u32, u32, u32, u32)) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, contenido).unwrap();
        let hora: SystemTime = chrono::Local
            .with_ymd_and_hms(y, mo, d, h, mi, 0)
            .unwrap()
            .into();
        fs::OpenOptions::new()
            .write(true)
            .open(path)
            .unwrap()
            .set_modified(hora)
            .unwrap();
    }

    const DIEZ: (i32, u32, u32, u32, u32) = (2024, 5, 1, 10, 30);
    const ONCE: (i32, u32, u32, u32, u32) = (2024, 5, 1, 11, 5);

    fn indexar(db: &Database, path: &Path, file_size: i64) {
        let ruta = path.to_string_lossy().to_string();
        db.insert_or_update_media(&MediaItem {
            id: 0,
            original_path: ruta.clone(),
            thumbnail_path: format!("{ruta}.thumb"),
            media_type: "video".to_string(),
            created_at: "2024-01-01 10:00:00".to_string(),
            file_size,
            rating: None,
            tags: Vec::new(),
            date_precision: None,
            description: None,
        })
        .unwrap();
    }

    fn nombres(dir: &Path) -> Vec<String> {
        let mut v: Vec<String> = fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        v.sort();
        v
    }

    #[test]
    fn un_archivo_identico_a_uno_ya_indexado_se_saltea() {
        let tmp = Temp::new("dedup-indice");
        let db = Database::in_memory().unwrap();
        let existente = tmp.0.join("biblioteca/viejo.mp4");
        escribir(&existente, b"mismo contenido", DIEZ);
        indexar(&db, &existente, b"mismo contenido".len() as i64);
        escribir(&tmp.0.join("tarjeta/IMG_1.mp4"), b"mismo contenido", DIEZ);
        let destino = tmp.0.join("destino");

        let r = import_into(&db, &tmp.0.join("tarjeta"), &destino).unwrap();

        assert_eq!((r.copied, r.skipped, r.errors), (0, 1, 0));
        assert!(
            !destino.exists(),
            "no hay nada que copiar: no se crea la carpeta"
        );
    }

    #[test]
    fn el_mismo_tamano_con_otro_contenido_no_cuenta_como_duplicado() {
        let tmp = Temp::new("dedup-tamano");
        let db = Database::in_memory().unwrap();
        let existente = tmp.0.join("biblioteca/viejo.mp4");
        escribir(&existente, b"contenido AAAA", DIEZ);
        indexar(&db, &existente, 14);
        escribir(&tmp.0.join("tarjeta/IMG_1.mp4"), b"contenido BBBB", DIEZ);

        let r = import_into(&db, &tmp.0.join("tarjeta"), &tmp.0.join("destino")).unwrap();

        assert_eq!((r.copied, r.skipped), (1, 0));
    }

    #[test]
    fn dos_origenes_identicos_entre_si_se_copian_una_sola_vez() {
        let tmp = Temp::new("dedup-origen");
        let db = Database::in_memory().unwrap();
        escribir(&tmp.0.join("tarjeta/a.mp4"), b"igual", DIEZ);
        escribir(&tmp.0.join("tarjeta/sub/b.mp4"), b"igual", DIEZ);

        let r = import_into(&db, &tmp.0.join("tarjeta"), &tmp.0.join("destino")).unwrap();

        assert_eq!((r.copied, r.skipped, r.errors), (1, 1, 0));
    }

    #[test]
    fn los_archivos_se_agrupan_en_una_subcarpeta_por_hora_de_captura() {
        let tmp = Temp::new("horas");
        let db = Database::in_memory().unwrap();
        escribir(&tmp.0.join("tarjeta/a.mp4"), b"uno", DIEZ);
        escribir(&tmp.0.join("tarjeta/b.mp4"), b"dos", ONCE);
        escribir(&tmp.0.join("tarjeta/c.mp4"), b"tres", (2024, 5, 1, 10, 59));
        let destino = tmp.0.join("destino");

        let r = import_into(&db, &tmp.0.join("tarjeta"), &destino).unwrap();

        assert_eq!(r.copied, 3);
        assert_eq!(nombres(&destino), ["2024-05-01 10", "2024-05-01 11"]);
        assert_eq!(nombres(&destino.join("2024-05-01 10")), ["a.mp4", "c.mp4"]);
        assert_eq!(nombres(&destino.join("2024-05-01 11")), ["b.mp4"]);
    }

    #[test]
    fn la_copia_conserva_la_fecha_de_modificacion_del_original() {
        let tmp = Temp::new("mtime");
        let db = Database::in_memory().unwrap();
        let origen = tmp.0.join("tarjeta/a.mp4");
        escribir(&origen, b"uno", DIEZ);
        let destino = tmp.0.join("destino");

        import_into(&db, &tmp.0.join("tarjeta"), &destino).unwrap();

        let copia = destino.join("2024-05-01 10/a.mp4");
        assert_eq!(
            copia.metadata().unwrap().modified().unwrap(),
            origen.metadata().unwrap().modified().unwrap()
        );
    }

    #[test]
    fn dos_archivos_distintos_con_el_mismo_nombre_se_copian_sin_pisarse() {
        let tmp = Temp::new("colision");
        let db = Database::in_memory().unwrap();
        escribir(&tmp.0.join("tarjeta/100/clip.mp4"), b"contenido A", DIEZ);
        escribir(&tmp.0.join("tarjeta/200/clip.mp4"), b"contenido B", DIEZ);
        let destino = tmp.0.join("destino");

        let r = import_into(&db, &tmp.0.join("tarjeta"), &destino).unwrap();

        assert_eq!((r.copied, r.skipped, r.errors), (2, 0, 0));
        let hora = destino.join("2024-05-01 10");
        assert_eq!(nombres(&hora), ["clip (1).mp4", "clip.mp4"]);
        let mut contenidos = vec![
            fs::read(hora.join("clip.mp4")).unwrap(),
            fs::read(hora.join("clip (1).mp4")).unwrap(),
        ];
        contenidos.sort();
        assert_eq!(
            contenidos,
            [b"contenido A".to_vec(), b"contenido B".to_vec()]
        );
    }

    #[test]
    fn importar_sobre_una_carpeta_con_el_mismo_nombre_no_pisa_lo_que_habia() {
        let tmp = Temp::new("no-pisa");
        let db = Database::in_memory().unwrap();
        let destino = tmp.0.join("destino");
        let previo = destino.join("2024-05-01 10/clip.mp4");
        fs::create_dir_all(previo.parent().unwrap()).unwrap();
        fs::write(&previo, b"ORIGINAL").unwrap();
        escribir(&tmp.0.join("tarjeta/clip.mp4"), b"NUEVO", DIEZ);

        let r = import_into(&db, &tmp.0.join("tarjeta"), &destino).unwrap();

        assert_eq!(r.copied, 1);
        assert_eq!(fs::read(&previo).unwrap(), b"ORIGINAL");
        assert_eq!(
            fs::read(destino.join("2024-05-01 10/clip (1).mp4")).unwrap(),
            b"NUEVO"
        );
    }

    #[test]
    fn un_origen_inexistente_es_un_error() {
        let tmp = Temp::new("sin-origen");
        let db = Database::in_memory().unwrap();

        let r = import_into(&db, &tmp.0.join("no-existe"), &tmp.0.join("destino"));

        assert!(r.is_err());
        assert!(!tmp.0.join("destino").exists());
    }

    #[test]
    fn un_archivo_que_no_es_media_se_ignora() {
        let tmp = Temp::new("no-media");
        let db = Database::in_memory().unwrap();
        escribir(&tmp.0.join("tarjeta/notas.txt"), b"texto", DIEZ);
        escribir(&tmp.0.join("tarjeta/a.mp4"), b"video", DIEZ);
        let destino = tmp.0.join("destino");

        let r = import_into(&db, &tmp.0.join("tarjeta"), &destino).unwrap();

        assert_eq!((r.copied, r.skipped, r.errors), (1, 0, 0));
        assert_eq!(nombres(&destino.join("2024-05-01 10")), ["a.mp4"]);
    }

    #[test]
    fn la_hora_de_captura_ilegible_cae_en_la_carpeta_sin_fecha() {
        assert_eq!(hour_bucket("2024-05-01 10:30:00"), "2024-05-01 10");
        assert_eq!(hour_bucket("fecha rota"), "sin-fecha");
        assert_eq!(hour_bucket(""), "sin-fecha");
    }

    #[test]
    fn el_destino_unico_no_reusa_una_carpeta_existente() {
        let tmp = Temp::new("unico");
        let primero = unique_destination(&tmp.0);
        fs::create_dir_all(&primero).unwrap();

        let segundo = unique_destination(&tmp.0);

        assert_ne!(primero, segundo);
        assert!(!segundo.exists());
    }

    #[test]
    fn importar_a_la_biblioteca_crea_una_carpeta_nueva_dentro_de_ella() {
        let tmp = Temp::new("media");
        let db = Database::in_memory().unwrap();
        escribir(&tmp.0.join("tarjeta/a.mp4"), b"video", DIEZ);
        let biblioteca = tmp.0.join("biblioteca");

        let r = import_media(&db, &tmp.0.join("tarjeta"), &biblioteca).unwrap();

        assert_eq!(r.copied, 1);
        assert_eq!(r.destination.parent().unwrap(), biblioteca);
        assert!(r.destination.join("2024-05-01 10/a.mp4").is_file());
    }

    fn guardar_imagen(dir: &Path, name: &str, fase: f32) {
        fs::create_dir_all(dir).unwrap();
        let img = image::ImageBuffer::from_fn(320, 240, |x, y| {
            let t = x as f32 / 320.0 * 9.0 + fase + (y as f32 / 240.0) * 2.0;
            let v = (128.0 + 100.0 * t.sin()) as u8;
            image::Rgb([v, v, v])
        });
        image::DynamicImage::ImageRgb8(img)
            .save(dir.join(name))
            .unwrap();
    }

    #[test]
    fn importar_y_reindexar_deja_lo_copiado_indexado_y_la_reimportacion_lo_saltea() {
        let tmp = Temp::new("e2e");
        let db = Database::in_memory().unwrap();
        let origen = tmp.0.join("tarjeta");
        guardar_imagen(&origen, "a.png", 0.0);
        guardar_imagen(&origen, "b.png", 2.0);
        let biblioteca = tmp.0.join("biblioteca");
        let thumbs = tmp.0.join("thumbs");
        let avisos = std::sync::Mutex::new(Vec::<usize>::new());
        let sumidero =
            |p: &crate::indexer::scanner::ScanProgress| avisos.lock().unwrap().push(p.processed);

        let r = import_and_reindex(&db, &origen, &biblioteca, Some(&thumbs), sumidero).unwrap();

        assert_eq!((r.copied, r.skipped, r.errors), (2, 0, 0));
        assert_eq!(r.destination.parent().unwrap(), biblioteca);
        assert_eq!(db.count().unwrap(), 2);
        let carpeta = r
            .destination
            .file_name()
            .unwrap()
            .to_string_lossy()
            .into_owned();
        let filtro = crate::indexer::database::MediaFilter {
            folder: Some(carpeta),
            ..Default::default()
        };
        assert_eq!(db.search(&filtro).unwrap().len(), 2);
        assert_eq!(avisos.lock().unwrap().last(), Some(&2));

        let otra = import_and_reindex(&db, &origen, &biblioteca, Some(&thumbs), sumidero).unwrap();

        assert_eq!((otra.copied, otra.skipped), (0, 2));
        assert_eq!(db.count().unwrap(), 2);
    }

    #[test]
    fn el_reindexado_que_falla_cuenta_como_error_de_la_importacion() {
        let tmp = Temp::new("reindex-falla");
        let db = Database::in_memory().unwrap();
        let origen = tmp.0.join("tarjeta");
        guardar_imagen(&origen, "a.png", 0.0);
        // Una carpeta de miniaturas que en realidad es un archivo: no se puede
        // crear, así que el reindexado no puede indexar lo copiado.
        let miniaturas = tmp.0.join("no-es-carpeta");
        fs::write(&miniaturas, b"x").unwrap();

        let r = import_and_reindex(
            &db,
            &origen,
            &tmp.0.join("biblioteca"),
            Some(&miniaturas),
            |_| {},
        )
        .unwrap();

        assert_eq!(r.copied, 1);
        assert!(r.errors >= 1, "errors = {}", r.errors);
        assert_eq!(db.count().unwrap(), 0);
    }

    /// Devuelve los permisos al salir para que la carpeta temporal se pueda borrar.
    struct Restaurar(PathBuf);

    impl Drop for Restaurar {
        fn drop(&mut self) {
            use std::os::unix::fs::PermissionsExt;
            let _ = fs::set_permissions(&self.0, fs::Permissions::from_mode(0o755));
        }
    }

    #[test]
    fn una_subcarpeta_ilegible_del_origen_cuenta_como_error() {
        use std::os::unix::fs::PermissionsExt;
        let tmp = Temp::new("subcarpeta-ilegible");
        let db = Database::in_memory().unwrap();
        escribir(&tmp.0.join("tarjeta/a.mp4"), b"video", DIEZ);
        let cerrada = tmp.0.join("tarjeta/cerrada");
        fs::create_dir_all(&cerrada).unwrap();
        fs::set_permissions(&cerrada, fs::Permissions::from_mode(0o000)).unwrap();
        let _restaurar = Restaurar(cerrada.clone());
        if fs::read_dir(&cerrada).is_ok() {
            // Corriendo como root los permisos no bloquean: no hay error que forzar.
            return;
        }

        let r = import_into(&db, &tmp.0.join("tarjeta"), &tmp.0.join("destino")).unwrap();

        assert_eq!(r.copied, 1);
        assert!(r.errors >= 1, "errors = {}", r.errors);
    }
}
