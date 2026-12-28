use crate::indexer::database::{Database, IndexEntry, MediaItem};
use crate::indexer::gps::{self, Coordinates};
use crate::indexer::path_locks::with_path_lock;
use crate::indexer::phash::is_reliable;
use crate::indexer::thumbnail::{
    generate_image_thumbnail_in, generate_video_thumbnail, is_image, is_video,
    regenerate_image_thumbnail, regenerate_image_thumbnail_in,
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
/// modificación (en nanosegundos con signo desde el epoch) y su tamaño. No lee el
/// contenido —sólo un `stat`—, así que comparar la firma guardada con la del
/// disco cuesta casi nada en cada escaneo. Dos ediciones que dejaran el mismo
/// mtime y el mismo tamaño no se distinguirían, pero una edición real cambia al
/// menos el mtime. `None` si no se pueden leer los metadatos del archivo.
///
/// Es el mismo par (mtime, tamaño) que [`crate::indexer::xmp::FileIdentity`] guarda
/// en el sidecar como identidad del archivo: se calcula con esa función para que las
/// dos no se desvíen (la firma del índice y la que decide a qué foto pertenece un
/// sidecar son el mismo dato).
fn file_signature(path: &Path) -> Option<(i64, i64)> {
    crate::indexer::xmp::FileIdentity::of(path).map(|id| (id.mtime, id.size))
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

/// Lee la fecha de captura de un EXIF ya parseado. `pub(crate)` para que el
/// panel de información ([`crate::indexer::photo_info`]) muestre la misma fecha
/// que el escaneo deriva, sin duplicar la normalización.
pub(crate) fn exif_datetime(exif: &exif::Exif) -> Option<String> {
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

/// La fecha de captura de un archivo —la misma regla que usa el escaneo— sin
/// pasar por el índice: el EXIF de la imagen con respaldo en el mtime, y el mtime
/// a secas para los videos (no llevan EXIF). La usa la importación para agrupar
/// los archivos por hora de captura antes de copiarlos, para que el agrupado
/// coincida con la fecha que la galería terminará mostrando. Devuelve el formato
/// `YYYY-MM-DD HH:MM:SS`.
pub(crate) fn capture_datetime_for(path: &Path, media_type: &str) -> String {
    let exif_dt = if media_type == "image" {
        read_image_exif(path).and_then(|(dt, _)| dt)
    } else {
        None
    };
    capture_datetime(exif_dt, path)
}

/// Refresca el puntaje y los tags de una imagen ya indexada desde su sidecar
/// XMP —la fuente de verdad, que viaja con la foto—, sin tocar la miniatura. Es
/// lo barato que se hace en cada escaneo para una foto que no cambió: así una
/// edición de puntaje/tags hecha desde otra app se refleja aunque la imagen en sí
/// no se reindexe. Sin sidecar (o si no se lee) se conserva lo que haya en la
/// cache; sólo se escribe si algo cambió. Los videos no llevan sidecar.
pub(crate) fn refresh_sidecar(db: &Database, path: &Path, media_type: &str, existing: &MediaItem) {
    // Leer el sidecar y aplicarlo a la cache va bajo el candado por ruta, el mismo
    // que toma `commit_sidecar_edit`: así este refresco nunca copia al índice el
    // valor transitorio que una edición en curso dejó en el sidecar entre su
    // escritura y su reversión. Espera a que la edición termine y lee el definitivo.
    // Un fallo de escritura acá sólo deja la cache sin refrescar hasta el próximo
    // escaneo —la fila ya estaba indexada—, así que se ignora como antes.
    let _ = with_path_lock(path, || {
        apply_sidecar_to_cache(db, path, media_type, existing)
    });
}

/// El núcleo de [`refresh_sidecar`] sin tomar el candado por ruta: lee el sidecar
/// y, si difiere de la cache, lo aplica (puede limpiar puntaje y tags). Lo llaman
/// `refresh_sidecar` —que toma el candado— y `process_candidate` cuando otro
/// escaneo ya reprocesó la ruta y el candado por ruta YA está tomado: volver a
/// tomarlo ahí trabaría el hilo contra sí mismo, porque el mutex no es reentrante.
/// Devuelve el error de la escritura para que el atajo de `process_candidate` pueda
/// reportar el fallo igual que el camino de procesamiento completo.
fn apply_sidecar_to_cache(
    db: &Database,
    path: &Path,
    media_type: &str,
    existing: &MediaItem,
) -> rusqlite::Result<()> {
    if media_type != "image" {
        return Ok(());
    }
    use crate::indexer::xmp::SidecarRead;
    // Sólo se aplica un sidecar que PERTENECE a la foto que está ahora en esta ruta:
    // su `vsk:FileId` coincide con la identidad actual del archivo (modelo convergente,
    // #112). Para una foto YA rastreada que cambió in situ, el escaneo re-selló su
    // sidecar a la identidad nueva (`process_candidate`), así que vuelve a coincidir y
    // sus datos se conservan; un `.xmp` de otra foto que ocupó la ruta no coincide, se
    // ignora sin borrarlo, y la cache conserva lo suyo. Un error de lectura (`Err`) o un
    // sidecar ajeno/ausente se tratan como «sin metadata»: no se pisa la cache.
    let Ok(SidecarRead::Owned(meta)) = crate::indexer::xmp::read_sidecar_owned_now(path) else {
        return Ok(());
    };
    let key = path.to_str().unwrap_or("");
    if meta.rating != existing.rating
        || meta.tags != existing.tags
        || meta.description != existing.description
    {
        db.set_rating(key, meta.rating)?;
        db.set_tags(key, &meta.tags)?;
        db.set_description(key, meta.description.as_deref())?;
    }
    Ok(())
}

/// Re-sella el sidecar de una foto YA rastreada a la identidad actual del archivo, si
/// hace falta (modelo convergente, #112). Cuando una foto que la galería ya seguía
/// cambia in situ, su archivo pasa a una identidad nueva pero su `.xmp` sigue estampado
/// con la vieja; re-sellarlo lo vuelve a hacer coincidir con el archivo, para que los
/// lectores (visor, exportación, próximo guardado, escaneo) lo reconozcan como propio
/// con la regla simple `id == id`. Sólo reescribe cuando hay sidecar y su `vsk:FileId`
/// difiere: idempotente, sin thrashing, no reescribe en cada escaneo. Se llama con el
/// candado por ruta YA tomado (desde `process_candidate`), que serializa el re-sellado
/// contra un guardado de edición (#74) o un escaneo concurrente (#78) sobre la misma
/// foto. Ante un fallo —el `.xmp` ilegible, el documento no preservable, o la escritura
/// fallando— el sidecar queda como estaba y se reporta pendiente: el que llama no avanza la
/// firma de la fila y el próximo escaneo reintenta; nunca se destruye nada.
///
/// `row_identity` es la identidad que la fila tiene REGISTRADA del archivo que indexó.
/// Sólo se re-sella el sidecar que es de ESTA foto: su `vsk:FileId` coincide con lo que
/// la fila registró (una edición in situ deja el sidecar con la identidad vieja, que es
/// justo la que la fila todavía tiene). Un `.xmp` ajeno —de otra foto que reusó la ruta
/// tras la papelera: la fila nueva quedó registrada con la identidad del archivo nuevo,
/// que no coincide con el `vsk:FileId` del `.xmp` viejo— NO se toca, para no adoptarlo
/// (sería reabrir #112). Un sidecar legacy sin identidad tampoco se re-sella acá: se deja
/// como propio por compatibilidad y lo adopta el próximo guardado.
///
/// Devuelve un [`RestampOutcome`]:
/// - `Unchanged`: no había que re-sellar (la fila no registra identidad, no hay sidecar, ya
///   estaba al día, o el `.xmp` es ajeno/legacy). No hay nada que deshacer.
/// - `Restamped { original }`: se re-selló y se escribió bien; `original` es el contenido
///   previo del `.xmp`, para restaurarlo si el commit de la fila falla después.
/// - `Failed`: el re-sellado de una foto rastreada era necesario pero FALLÓ —el `.xmp` no se
///   pudo leer, no se pudo preservar el documento, o falló la escritura—. El original quedó
///   intacto. Ante `Failed` el que llama NO debe avanzar la firma de la fila, para que el
///   próximo escaneo lo reintente y no se pierda la pertenencia del sidecar (si la firma
///   avanzara, el sidecar viejo dejaría de coincidir con la fila nueva y sus ediciones se
///   tratarían como ajenas).
fn restamp_tracked_sidecar(
    path: &Path,
    row_identity: Option<crate::indexer::xmp::FileIdentity>,
    file_id: crate::indexer::xmp::FileIdentity,
) -> RestampOutcome {
    use crate::indexer::xmp;
    // Sin identidad registrada en la fila (fila vieja con `mtime` NULL) no se puede saber
    // si el sidecar es de esta foto: no se re-sella (se cae al comportamiento previo a #112).
    let Some(row_id) = row_identity else {
        return RestampOutcome::Unchanged;
    };
    // Hay que distinguir "no hay sidecar" de "el sidecar no se pudo leer":
    //   - `Ok(None)`: no existe el `.xmp`, no hay nada que re-sellar.
    //   - `Err(_)`: el `.xmp` existe pero fue ilegible un momento. Puede ser el de ESTA foto;
    //     si avanzáramos la firma, el próximo escaneo tomaría el atajo de archivo-sin-cambios
    //     y no re-sellaría nunca, y el sidecar propio quedaría ajeno para siempre. Se reporta
    //     pendiente (`Failed`) para que la firma NO avance y el próximo escaneo reintente.
    let raw = match xmp::read_sidecar_raw(path) {
        Ok(Some(raw)) => raw,
        Ok(None) => return RestampOutcome::Unchanged,
        Err(_) => return RestampOutcome::Failed,
    };
    let sidecar_id = xmp::parse_xmp(&raw).identity;
    // Ya al día (idempotente), o no es de esta foto (ajeno de una ruta reusada, o legacy sin
    // identidad): no se toca.
    if sidecar_id == Some(file_id) || sidecar_id != Some(row_id) {
        return RestampOutcome::Unchanged;
    }
    // Es el sidecar de esta foto y hay que re-sellarlo. Si no se puede preservar el documento
    // (`restamp_identity` devuelve `None`) o falla la escritura, se deja el original intacto y
    // se reporta pendiente (`Failed`).
    match xmp::restamp_identity(&raw, file_id) {
        Some(restamped) => match xmp::write_sidecar_atomic(path, &restamped) {
            Ok(()) => RestampOutcome::Restamped { original: raw },
            Err(_) => RestampOutcome::Failed,
        },
        None => RestampOutcome::Failed,
    }
}

/// Resultado de [`restamp_tracked_sidecar`]. Lo necesita `process_candidate` para saber, si
/// el commit de la fila falla después, que tiene que devolver el sidecar a su contenido
/// previo (variante `Restamped`), y para abandonar el procesamiento sin avanzar la firma
/// (variante `Failed`).
enum RestampOutcome {
    /// No había nada que re-sellar; no hay nada que deshacer.
    Unchanged,
    /// Se re-selló el sidecar a la identidad actual. `original` guarda el contenido previo,
    /// para restaurarlo si el commit de la fila falla.
    Restamped { original: String },
    /// El re-sellado era necesario pero falló; el original quedó intacto y la firma no debe
    /// avanzar.
    Failed,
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
/// - **Firma distinta** → `true`: la foto se editó in situ; se reencola para
///   reprocesarla entera y que nada quede a medias. La miniatura no se borra acá:
///   `process_candidate` la regenera siempre desde el original y la reemplaza de
///   forma atómica, así nunca hay una ventana sin miniatura si algo falla.
/// - **No se puede leer la firma del disco** (archivo inaccesible un momento) →
///   `false`: no se reprocesa a ciegas; se refresca el sidecar y se reintenta en
///   el próximo escaneo.
fn reconcile_entry(db: &Database, path: &Path, media_type: &str) -> bool {
    let key = path.to_str().unwrap_or("");
    let Ok(Some((existing, stored_mtime))) = db.entry_with_mtime(key) else {
        // No indexado (o error de lectura): tratarlo como nuevo. Un error de base
        // real se vuelve a ver al insertar, donde se cuenta como error del escaneo.
        return true;
    };
    let Some((cur_mtime, cur_size)) = file_signature(path) else {
        // No se pudo leer la firma: no decidir a ciegas, refrescar el sidecar y
        // reintentar luego.
        refresh_sidecar(db, path, media_type, &existing);
        return false;
    };
    match stored_mtime {
        Some(mtime) if mtime == cur_mtime && existing.file_size == cur_size => {
            // Sin cambios: sólo el refresco barato del sidecar. Como la foto no cambió,
            // su `vsk:FileId` sigue coincidiendo con el archivo, así que una edición
            // externa de puntaje/tags en el sidecar (digiKam) se aplica igual.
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
            // Firma distinta: la foto se editó in situ. Se reencola para reprocesarla
            // entera; `process_candidate` re-sella su sidecar a la identidad nueva bajo
            // el candado (modelo convergente, #112) y aplica su metadata en esa pasada.
            // La firma sigue pendiente hasta que el reproceso termine bien, y la
            // miniatura se regenera desde el original y se reemplaza de forma atómica,
            // así no hay ventana sin miniatura si algo falla.
            true
        }
    }
}

/// Procesa un candidato —una ruta nueva o editada in situ— de punta a punta:
/// genera la miniatura y el hash, lee el EXIF y el sidecar, y escribe la fila con
/// sus datos derivados y su firma. La invariante que sostiene toda la feature es
/// que **la firma guardada nunca diga «al día» sobre datos derivados que no se
/// llegaron a actualizar**, así que:
///
/// - La firma se captura ANTES de leer el contenido: si el archivo se edita
///   durante el procesamiento, la firma guardada es la del estado indexado y el
///   próximo escaneo ve la diferencia y reprocesa (en vez de certificar una
///   mezcla con una firma nueva).
/// - Si la imagen se vuelve ilegible al leer su EXIF (error de E/S, distinto de
///   «sin EXIF»), no se indexa ni se avanza la firma: queda pendiente para el
///   próximo escaneo (una fila existente conserva su firma vieja).
/// - La firma es lo ÚLTIMO que se escribe, y sólo si la ubicación y el hash se
///   guardaron bien. Si algún derivado falla, la firma no avanza: en una fila
///   existente se reprocesa, y una fila nueva completa GPS/hash por el relleno.
///
/// `thumbnails_dir` se recibe como parámetro —en vez de resolverlo contra la
/// cache del sistema— para poder probar la función sobre una carpeta temporal.
/// Devuelve `false` si la entrada no se pudo procesar (para contarla como error
/// del escaneo).
fn process_candidate(
    db: &Database,
    path: &Path,
    media_type: &str,
    thumbnails_dir: Option<&Path>,
) -> bool {
    // La firma (mtime+size) se toma antes de leer el contenido. Sin un `stat`
    // legible no se indexa: el archivo está fuera de alcance, se reintenta luego.
    let Some((mtime, file_size)) = file_signature(path) else {
        return false;
    };
    // La identidad del archivo que está ahora en esta ruta —el mismo par que la
    // firma—, para aplicar sólo un sidecar que le pertenezca y no el de una foto
    // anterior que ocupó la ruta (p. ej. una borrada cuyo `.xmp` quedó).
    let file_id = Some(crate::indexer::xmp::FileIdentity {
        mtime,
        size: file_size,
    });

    // Toda la ventana re-chequear→procesar→escribir va bajo el candado por ruta, el
    // mismo que usan `commit_sidecar_edit` (#74) y `refresh_sidecar`. Es POR RUTA:
    // dos rutas distintas usan candados distintos, así que el `par_iter` del escaneo
    // no se serializa salvo sobre la MISMA foto —y dentro de un escaneo cada ruta
    // aparece una sola vez, así que en el caso común no hay contención—. Serializa
    // dos carreras sobre esa foto: contra un guardado de edición concurrente (#74),
    // para que el puntaje y los tags que se aplican a la cache salgan del sidecar
    // definitivo y no del transitorio que la edición deja entre su escritura y su
    // reversión; y contra otro escaneo concurrente sobre la misma ruta (#78), donde
    // el segundo en entrar ve la firma que ya dejó el primero y no rehace el trabajo.
    with_path_lock(path, || {
        let key = path.to_str().unwrap_or("");
        // ¿Hay fila para esta ruta? Distingue una foto YA rastreada (edición in situ:
        // hay fila con su historia y sus ediciones) de un alta (ruta nueva, o reusada
        // tras la papelera, que limpió la fila). El modelo convergente (#112) sólo
        // re-sella el sidecar de una foto rastreada; un alta no re-sella, así que un
        // `.xmp` de otra foto que ocupó la ruta queda ajeno y no se hereda.
        let existing_row = db.entry_with_mtime(key).ok().flatten();

        // Single-flight por ruta (#78): si otro escaneo ya reprocesó esta ruta a esta
        // misma firma mientras esperábamos el candado, la fila ya quedó al día. No se
        // regenera la miniatura ni se reescribe la fila —sería trabajo duplicado, y en
        // el peor caso una escritura pisando a la otra—. Se hace sólo el refresco
        // barato del sidecar (lo mismo que `reconcile_entry` para una foto sin
        // cambios), por si llegó una edición de puntaje/tags, y se sale como procesado:
        // no es un error, la ruta quedó consistente. Se compara contra la firma
        // capturada arriba, no contra el disco, para que una edición in situ ocurrida
        // entretanto (firma distinta) sí dispare el reproceso en vez de saltearse.
        if let Some((existing, Some(stored_mtime))) = &existing_row {
            if *stored_mtime == mtime && existing.file_size == file_size {
                // Si el refresco barato del sidecar falla al escribir en la base, se
                // reporta como error del escaneo —igual que el camino completo cuando
                // `index_entry_atomic` falla—, en vez de dar éxito con la cache sin
                // actualizar.
                return apply_sidecar_to_cache(db, path, media_type, existing).is_ok();
            }
        }

        // De las imágenes se lee el EXIF primero —antes de generar la miniatura—: de
        // ahí salen la fecha de captura y la ubicación GPS. `None` significa que la
        // imagen se volvió ilegible (error de E/S), no «sin EXIF»: se sale sin indexar
        // ni escribir nada, para no dejar una miniatura huérfana que un escaneo
        // posterior reutilizaría para un contenido ya cambiado. Si se generara la
        // miniatura antes y después fallara el EXIF, esa miniatura vieja quedaría en
        // disco y la próxima pasada la daría por buena. Una imagen legible sin EXIF da
        // `Some((None, None))` y sí se indexa.
        let (exif_dt, coords): (Option<String>, Option<Option<Coordinates>>) =
            if media_type == "image" {
                match read_image_exif(path) {
                    Some((dt, coords)) => (dt, Some(coords)),
                    None => return false,
                }
            } else {
                (None, None)
            };

        // Las imágenes traen además su hash perceptual (para agrupar duplicados),
        // calculado de la misma decodificación que la miniatura; los videos no. La
        // miniatura se REGENERA siempre desde el original: un candidato es una ruta
        // nueva o editada, nunca una sin cambios, así que reusar la cacheada
        // devolvería el contenido viejo de una edición o una miniatura huérfana de un
        // intento anterior fallido. El guardado es atómico, así que no hay ventana sin
        // miniatura si algo falla.
        let thumbnail_result: Result<(PathBuf, Option<u64>), String> = match media_type {
            "image" => match thumbnails_dir {
                Some(dir) => regenerate_image_thumbnail_in(path, dir)
                    .map(|fp| (fp.thumbnail_path, Some(fp.phash))),
                None => {
                    regenerate_image_thumbnail(path).map(|fp| (fp.thumbnail_path, Some(fp.phash)))
                }
            },
            "video" => generate_video_thumbnail(path).map(|p| (p, None)),
            _ => return false,
        };
        let (thumbnail_path, phash) = match thumbnail_result {
            Ok(value) => value,
            Err(e) => {
                info!("Skipped {:?}: {}", path.file_name().unwrap_or_default(), e);
                return false;
            }
        };

        // Re-verificación de la firma tras el trabajo lento (EXIF + miniatura) y antes
        // de leer el sidecar y escribir (#112, hilo Minor). La identidad se capturó al
        // entrar; si el archivo se reemplazó en esa ventana, esa identidad quedó vieja y
        // aplicaríamos el sidecar al contenido equivocado (y guardaríamos una firma que
        // no es la del archivo actual). Se abandona: la firma guardada no avanza (sigue
        // la de la fila previa, o la fila nueva no entra) y el próximo escaneo lo
        // reprocesa con la firma correcta. Es la misma invariante de #75, extendida a la
        // identidad usada para la pertenencia.
        if file_signature(path) != Some((mtime, file_size)) {
            return false;
        }

        // Modelo convergente (#112): si esta foto YA estaba rastreada (hay fila) y
        // cambió in situ, su sidecar quedó estampado con la identidad vieja. Se re-sella
        // su `vsk:FileId` a la identidad actual —bajo el candado que ya tenemos y recién
        // tras confirmar, en la re-verificación de arriba, que el archivo no se movió—
        // para que vuelva a coincidir con el archivo y se reconozca como propio con la
        // regla simple `id == id`. Sólo se re-sella el sidecar de ESTA foto: su identidad
        // coincide con la que la fila registró (`row_identity`). Un alta (sin fila), o una
        // ruta reusada tras la papelera cuya fila nueva quedó registrada con la identidad
        // del archivo nuevo, deja ajeno el `.xmp` de la otra foto y NO lo re-sella: no se
        // hereda (el bug central de #112).
        let restamp = if media_type == "image" {
            if let Some(id) = file_id {
                let row_identity = existing_row.as_ref().and_then(|(item, stored_mtime)| {
                    stored_mtime.map(|m| crate::indexer::xmp::FileIdentity {
                        mtime: m,
                        size: item.file_size,
                    })
                });
                restamp_tracked_sidecar(path, row_identity, id)
            } else {
                RestampOutcome::Unchanged
            }
        } else {
            RestampOutcome::Unchanged
        };
        // Si el re-sellado de una foto rastreada era necesario pero falló, no se avanza la
        // firma: se abandona el procesamiento (como el abandono por firma de arriba), la firma
        // guardada no avanza y el próximo escaneo reintenta. Así el sidecar viejo sigue
        // coincidiendo con la fila y no se pierde su pertenencia.
        if matches!(restamp, RestampOutcome::Failed) {
            return false;
        }

        // El sidecar XMP es la fuente de verdad del puntaje, los tags y la descripción.
        // `Owned` —aunque venga vacío, con el puntaje, los tags o la nota borrados— se
        // aplica autoritativo (puede limpiar); un sidecar ausente, ilegible o ajeno
        // (otra foto ocupó la ruta: identidad distinta) conserva lo que haya en la cache,
        // así una foto nueva en la ruta de una borrada no hereda el `.xmp` viejo. La
        // pertenencia es la regla simple `sidecar.id == archivo.id`: para una foto
        // rastreada el re-sellado de arriba ya la hizo coincidir.
        let sidecar = if media_type == "image" {
            match crate::indexer::xmp::read_sidecar_owned(path, file_id) {
                Ok(crate::indexer::xmp::SidecarRead::Owned(meta)) => Some(meta),
                _ => None,
            }
        } else {
            None
        };
        let (rating, tags, description) = match &sidecar {
            Some(meta) => (meta.rating, meta.tags.clone(), meta.description.clone()),
            None => (None, Vec::new(), None),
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
            // El escaneo deriva la fecha del EXIF/mtime: no la fija. Si la foto
            // ya tiene una fecha corregida, el upsert la conserva (no la pisa).
            date_precision: None,
            description,
        };

        // El alta de la fila, sus datos derivados (puntaje/tags del sidecar,
        // ubicación, hash) y la firma van en una ÚNICA transacción: o entra todo o
        // no entra nada. Un corte del proceso en esta ventana ya no deja una fila a
        // medias (#77). La firma sigue siendo el último dato dentro de la
        // transacción —el invariante de #75—, ahora garantizado por el motor. La
        // miniatura ya se escribió ARRIBA, fuera de la transacción: es un archivo en
        // disco, no es transaccionable; si la transacción revierte queda una
        // miniatura huérfana sin fila que la referencie, y el próximo escaneo
        // reprocesa y la sobrescribe (aceptable, lo cubre el invariante de #75).
        let entry = IndexEntry {
            item: &item,
            apply_metadata: sidecar.is_some(),
            coords,
            phash,
            signature: (mtime, file_size),
        };
        if let Err(e) = db.index_entry_atomic(&entry) {
            info!("Error indexing media entry: {}", e);
            // El commit de la fila falló. Si recién re-sellamos el sidecar a la identidad
            // nueva, hay que devolverlo a su contenido previo: si quedara estampado con la
            // identidad nueva mientras la fila sigue en la vieja, un guardado en esa ventana lo
            // trataría como ajeno y descartaría su árbol de ediciones. Como el candado por ruta
            // sigue tomado, ningún guardado ni escaneo puede colarse hasta que restauremos. Es
            // mejor esfuerzo: si la restauración también falla, la firma de la fila tampoco
            // avanzó, así que el próximo escaneo reencuentra la firma distinta y reintenta
            // (el re-sellado es idempotente si el sidecar ya quedó en la identidad nueva).
            if let RestampOutcome::Restamped { original } = &restamp {
                if let Err(re) = crate::indexer::xmp::write_sidecar_atomic(path, original) {
                    info!(
                        "No se pudo restaurar el sidecar tras fallar el commit de la fila: {}",
                        re
                    );
                }
            }
            return false;
        }
        true
    })
}

pub async fn scan_media_directories(
    db: &Database,
    window: &Window,
) -> Result<ScanProgress, String> {
    scan_directories(db, window, &get_media_directories()).await
}

/// Escanea un conjunto concreto de directorios en vez de las carpetas fijas de
/// la biblioteca. Es el núcleo de [`scan_media_directories`] —que le pasa
/// `get_media_directories()`— y también lo usa la importación para reindexar
/// sólo la carpeta recién copiada, sin recorrer la biblioteca entera. Comparte
/// toda la mecánica (reconciliación por firma, procesamiento en paralelo,
/// relleno de hash y GPS), así que una ruta ya indexada se saltea igual y el
/// reindexado de lo importado no reprocesa lo que ya estaba.
pub async fn scan_directories(
    db: &Database,
    window: &Window,
    media_dirs: &[PathBuf],
) -> Result<ScanProgress, String> {
    // La carpeta de miniaturas se resuelve una vez: la usan la invalidación por
    // firma (dentro del núcleo) y el relleno de hashes (al final).
    let thumbnails_dir = crate::indexer::thumbnail::get_thumbnails_dir().ok();
    let progress = scan_paths(db, media_dirs, thumbnails_dir.as_deref(), |progress| {
        let _ = window.emit("scan_progress", progress.clone());
    })?;

    // Los rellenos recorren la biblioteca ENTERA (sus consultas no filtran por
    // ruta), así que van sólo en el escaneo de la biblioteca completa, no en el
    // núcleo `scan_paths`: una importación reindexa sólo su carpeta y no debe
    // re-decodificar ni releer el EXIF de toda la biblioteca en cada import. Las
    // rutas nuevas ya salen con hash y GPS de `process_candidate`; el relleno es
    // sólo para las filas viejas anteriores a esas columnas.
    if let Some(dir) = thumbnails_dir.as_deref() {
        backfill_missing_phash(db, dir);
    }
    backfill_missing_gps(db);

    Ok(progress)
}

/// El núcleo del escaneo, sin dependencia de Tauri: recibe la carpeta de
/// miniaturas y un sumidero de progreso en vez de una `Window` —igual que
/// `process_candidate` recibe `thumbnails_dir` para poder probarse sobre una
/// carpeta temporal—, así todo el recorrido (reconciliación por firma,
/// procesamiento en paralelo, relleno de hash y GPS) se prueba sin una ventana
/// real. `on_progress` se llama con el avance cada 10 archivos y al terminar:
/// `scan_directories` le pasa un cierre que lo emite a la interfaz, y la
/// importación, uno que lo reenvía como su propio avance.
pub fn scan_paths(
    db: &Database,
    media_dirs: &[PathBuf],
    thumbnails_dir: Option<&Path>,
    on_progress: impl Fn(&ScanProgress) + Sync,
) -> Result<ScanProgress, String> {
    info!("Scanning media directories: {:?}", media_dirs);

    // Collect the media files that need (re)processing first (sequential, cheap).
    // Una ruta ya vista no se saltea sin más: se compara su firma (mtime+size)
    // con la del disco. Si no cambió, se la refresca barato y se sigue; si se
    // editó in situ, se la reencola para reindexarla; las anteriores a la firma
    // se rellenan. Todo eso vive en `reconcile_entry`.
    let mut candidates: Vec<(PathBuf, &'static str)> = Vec::new();
    for dir in media_dirs {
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
            if reconcile_entry(db, path, media_type) {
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
        if !process_candidate(db, path, media_type, thumbnails_dir) {
            errors.fetch_add(1, Ordering::Relaxed);
        }

        let done = processed.fetch_add(1, Ordering::Relaxed) + 1;
        if done.is_multiple_of(10) || done == total {
            on_progress(&ScanProgress {
                total_found: total,
                processed: done,
                errors: errors.load(Ordering::Relaxed),
            });
        }
    });

    // Los rellenos de hash y GPS recorren la biblioteca ENTERA y NO van acá: los
    // corre `scan_directories` (el escaneo de la biblioteca completa) después de
    // este núcleo. Una importación llama a `scan_paths` sólo sobre su carpeta
    // nueva y no tiene por qué re-decodificar ni releer el EXIF de toda la
    // biblioteca; las rutas nuevas ya salen con hash y GPS de `process_candidate`.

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
            date_precision: None,
            description: None,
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
            date_precision: None,
            description: None,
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

        assert!(reconcile_entry(&db, &foto, "image"));
    }

    #[test]
    fn una_foto_sin_cambios_no_se_reprocesa() {
        let tmp = Temp::new("firma-igual");
        let db = Database::in_memory().unwrap();
        let foto = guardar(&tmp.0, "a.png", false, 0.0);
        let firma = indexar_con_firma(&db, &foto);

        assert!(!reconcile_entry(&db, &foto, "image"));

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

        assert!(reconcile_entry(&db, &foto, "image"));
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

        assert!(reconcile_entry(&db, &foto, "image"));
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

        assert!(reconcile_entry(&db, &foto, "image"));
    }

    #[test]
    fn una_fila_sin_firma_se_rellena_sin_reprocesar() {
        let tmp = Temp::new("firma-backfill");
        let db = Database::in_memory().unwrap();
        let foto = guardar(&tmp.0, "a.png", false, 0.0);
        // Fila anterior a la columna: indexada pero con mtime NULL.
        alta(&db, &foto, "image");
        assert_eq!(mtime_guardado(&db, &foto), None);

        assert!(!reconcile_entry(&db, &foto, "image"));

        let (mtime, size) = file_signature(&foto).unwrap();
        let (fila, guardado) = db
            .entry_with_mtime(foto.to_str().unwrap())
            .unwrap()
            .unwrap();
        assert_eq!(guardado, Some(mtime));
        assert_eq!(fila.file_size, size);
        // Con la firma ya guardada, el siguiente escaneo tampoco reprocesa.
        assert!(!reconcile_entry(&db, &foto, "image"));
    }

    #[test]
    fn si_no_se_puede_leer_la_firma_del_disco_no_se_reprocesa() {
        let tmp = Temp::new("firma-ilegible");
        let db = Database::in_memory().unwrap();
        // Fila presente, archivo inexistente en disco.
        let fantasma = tmp.0.join("fantasma.png");
        alta(&db, &fantasma, "image");

        assert!(!reconcile_entry(&db, &fantasma, "image"));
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

        assert!(reconcile_entry(&db, &foto, "image"));
    }

    // --- process_candidate: el procesamiento de un candidato del escaneo ----

    /// Escribe el sidecar XMP de `foto` con el puntaje y las etiquetas dados, como
    /// lo haría otra app: parte de un documento vacío y aplica las ediciones.
    fn escribir_sidecar(foto: &Path, rating: Option<u8>, tags: &[&str]) {
        use crate::indexer::xmp::{update_xmp, write_sidecar_atomic, SidecarEdit};
        let xml = update_xmp("", &SidecarEdit::Rating(rating));
        let xml = update_xmp(
            &xml,
            &SidecarEdit::Tags(tags.iter().map(|t| t.to_string()).collect()),
        );
        write_sidecar_atomic(foto, &xml).unwrap();
    }

    fn puntaje(db: &Database, foto: &Path) -> Option<u8> {
        db.get_by_path(foto.to_str().unwrap())
            .unwrap()
            .unwrap()
            .rating
    }

    /// Un guardado en curso deja un sidecar transitorio (5 estrellas) y lo revierte
    /// (`sidecar_previo`). Mientras tiene el candado, otro hilo procesa la foto como
    /// lo haría el escaneo. Devuelve el puntaje que quedó en la cache.
    fn puntaje_tras_procesar_durante_un_guardado_fallido(
        nombre: &str,
        sidecar_previo: Option<u8>,
    ) -> Option<u8> {
        let tmp = Temp::new(nombre);
        let thumbs = tmp.0.join("thumbs");
        let db = Database::in_memory().unwrap();
        let foto = guardar(&tmp.0, "a.png", false, 0.0);
        if sidecar_previo.is_some() {
            escribir_sidecar(&foto, sidecar_previo, &[]);
        }

        std::thread::scope(|s| {
            let mut escaneo = None;
            with_path_lock(&foto, || {
                // Ventana de la edición: sidecar nuevo escrito, aún sin confirmar.
                escribir_sidecar(&foto, Some(5), &[]);
                escaneo = Some(s.spawn(|| process_candidate(&db, &foto, "image", Some(&thumbs))));
                // Margen para que, sin candado, el procesamiento (miniatura incluida)
                // alcance a leer el sidecar transitorio antes de la reversión.
                std::thread::sleep(std::time::Duration::from_millis(400));
                // La cache falló: se revierte el sidecar a su contenido previo.
                match sidecar_previo {
                    Some(r) => escribir_sidecar(&foto, Some(r), &[]),
                    None => std::fs::remove_file(crate::indexer::xmp::sidecar_path(&foto)).unwrap(),
                }
            });
            assert!(escaneo.unwrap().join().unwrap());
        });

        puntaje(&db, &foto)
    }

    #[test]
    fn procesar_durante_un_guardado_fallido_no_copia_el_valor_sin_confirmar_con_sidecar_previo() {
        let rating =
            puntaje_tras_procesar_durante_un_guardado_fallido("carrera-proc-prev", Some(2));

        assert_eq!(
            rating,
            Some(2),
            "debe indexar el sidecar revertido, no el 5"
        );
    }

    #[test]
    fn procesar_durante_un_guardado_fallido_no_copia_el_valor_sin_confirmar_sin_sidecar_previo() {
        let rating = puntaje_tras_procesar_durante_un_guardado_fallido("carrera-proc-sin", None);

        assert_eq!(rating, None, "sin sidecar previo el 5 quedaría pegado");
    }

    #[test]
    fn procesar_una_imagen_nueva_la_indexa_con_hash_y_firma() {
        let tmp = Temp::new("proc-nueva");
        let thumbs = tmp.0.join("thumbs");
        let db = Database::in_memory().unwrap();
        let foto = guardar(&tmp.0, "a.png", false, 0.0);

        assert!(process_candidate(&db, &foto, "image", Some(&thumbs)));

        let (fila, mtime) = db
            .entry_with_mtime(foto.to_str().unwrap())
            .unwrap()
            .unwrap();
        let (disco_mtime, disco_size) = file_signature(&foto).unwrap();
        assert_eq!(mtime, Some(disco_mtime));
        assert_eq!(fila.file_size, disco_size);
        assert!(db.images_missing_phash().unwrap().is_empty());
        // Con la firma guardada, el siguiente escaneo no la reprocesa.
        assert!(!reconcile_entry(&db, &foto, "image"));
    }

    #[test]
    fn reprocesar_una_foto_editada_actualiza_la_firma_guardada() {
        let tmp = Temp::new("proc-reprocesa");
        let thumbs = tmp.0.join("thumbs");
        let db = Database::in_memory().unwrap();
        let foto = guardar(&tmp.0, "a.png", false, 0.0);
        assert!(process_candidate(&db, &foto, "image", Some(&thumbs)));
        let antes = db
            .entry_with_mtime(foto.to_str().unwrap())
            .unwrap()
            .unwrap();

        // Edición in situ: otro contenido y tamaño, y un mtime posterior firme.
        guardar(&tmp.0, "a.png", true, 0.0);
        let archivo = std::fs::OpenOptions::new().write(true).open(&foto).unwrap();
        archivo
            .set_modified(std::time::SystemTime::now() + std::time::Duration::from_secs(60))
            .unwrap();
        drop(archivo);
        assert!(reconcile_entry(&db, &foto, "image"));
        assert!(process_candidate(&db, &foto, "image", Some(&thumbs)));

        let despues = db
            .entry_with_mtime(foto.to_str().unwrap())
            .unwrap()
            .unwrap();
        let (disco_mtime, disco_size) = file_signature(&foto).unwrap();
        assert_ne!(despues.1, antes.1);
        assert_eq!(despues.1, Some(disco_mtime));
        assert_eq!(despues.0.file_size, disco_size);
        assert!(!reconcile_entry(&db, &foto, "image"));
    }

    /// Deja la firma guardada de `foto` distinta de la del disco, como si el archivo
    /// hubiera cambiado desde el último pase: así el siguiente `process_candidate`
    /// NO entra por el atajo single-flight (#78) y recorre el reproceso completo.
    fn invalidar_firma_guardada(db: &Database, foto: &Path) {
        db.set_signature(foto.to_str().unwrap(), 0, 0).unwrap();
    }

    #[test]
    fn un_sidecar_sin_puntaje_limpia_el_puntaje_viejo_al_reprocesar() {
        let tmp = Temp::new("proc-sidecar-borra");
        let thumbs = tmp.0.join("thumbs");
        let db = Database::in_memory().unwrap();
        let foto = guardar(&tmp.0, "a.png", false, 0.0);
        assert!(process_candidate(&db, &foto, "image", Some(&thumbs)));
        db.set_rating(foto.to_str().unwrap(), Some(5)).unwrap();
        db.set_tags(foto.to_str().unwrap(), &["viejo".to_string()])
            .unwrap();
        // Otra app borró puntaje y etiquetas: sidecar legible pero vacío.
        escribir_sidecar(&foto, None, &[]);
        invalidar_firma_guardada(&db, &foto);

        assert!(process_candidate(&db, &foto, "image", Some(&thumbs)));

        let fila = db.get_by_path(foto.to_str().unwrap()).unwrap().unwrap();
        assert_eq!(fila.rating, None);
        assert!(fila.tags.is_empty());
    }

    #[test]
    fn un_sidecar_con_puntaje_lo_aplica_al_reprocesar() {
        let tmp = Temp::new("proc-sidecar-aplica");
        let thumbs = tmp.0.join("thumbs");
        let db = Database::in_memory().unwrap();
        let foto = guardar(&tmp.0, "a.png", false, 0.0);
        assert!(process_candidate(&db, &foto, "image", Some(&thumbs)));
        db.set_rating(foto.to_str().unwrap(), Some(5)).unwrap();
        escribir_sidecar(&foto, Some(3), &["playa"]);
        invalidar_firma_guardada(&db, &foto);

        assert!(process_candidate(&db, &foto, "image", Some(&thumbs)));

        let fila = db.get_by_path(foto.to_str().unwrap()).unwrap().unwrap();
        assert_eq!(fila.rating, Some(3));
        assert_eq!(fila.tags, vec!["playa".to_string()]);
    }

    #[test]
    fn sin_sidecar_reprocesar_conserva_el_puntaje_de_la_cache() {
        let tmp = Temp::new("proc-sin-sidecar");
        let thumbs = tmp.0.join("thumbs");
        let db = Database::in_memory().unwrap();
        let foto = guardar(&tmp.0, "a.png", false, 0.0);
        assert!(process_candidate(&db, &foto, "image", Some(&thumbs)));
        db.set_rating(foto.to_str().unwrap(), Some(4)).unwrap();
        invalidar_firma_guardada(&db, &foto);

        assert!(process_candidate(&db, &foto, "image", Some(&thumbs)));

        assert_eq!(puntaje(&db, &foto), Some(4));
    }

    #[test]
    fn un_archivo_que_no_es_imagen_legible_no_se_indexa_ni_guarda_firma() {
        let tmp = Temp::new("proc-ilegible");
        let thumbs = tmp.0.join("thumbs");
        let db = Database::in_memory().unwrap();
        let rota = tmp.0.join("rota.png");
        std::fs::write(&rota, b"no es una imagen").unwrap();

        assert!(!process_candidate(&db, &rota, "image", Some(&thumbs)));

        assert!(db
            .entry_with_mtime(rota.to_str().unwrap())
            .unwrap()
            .is_none());
    }

    #[test]
    fn reprocesar_una_foto_editada_regenera_su_miniatura_y_su_hash() {
        let tmp = Temp::new("proc-regenera");
        let thumbs = tmp.0.join("thumbs");
        let db = Database::in_memory().unwrap();
        let foto = guardar(&tmp.0, "a.png", false, 0.0);
        assert!(process_candidate(&db, &foto, "image", Some(&thumbs)));
        let miniatura = crate::indexer::thumbnail::thumbnail_path_for(&foto, &thumbs);
        let antes = std::fs::read(&miniatura).unwrap();
        // Una copia con el contenido nuevo, para comparar el hash guardado.
        let copia = guardar(&tmp.0, "copia.png", false, 3.0);

        // Edición in situ: la foto pasa a tener el contenido de la copia.
        std::fs::copy(&copia, &foto).unwrap();
        assert!(process_candidate(&db, &foto, "image", Some(&thumbs)));
        assert!(process_candidate(&db, &copia, "image", Some(&thumbs)));

        // La miniatura se rehízo desde el original (no se reusó la vieja)...
        assert_ne!(std::fs::read(&miniatura).unwrap(), antes);
        // ...y el hash guardado es el del contenido nuevo: ahora son duplicados.
        assert_eq!(db.duplicate_groups(0).unwrap().len(), 1);
    }

    /// Procesa una imagen nueva con un trigger que hace fallar el `UPDATE` de
    /// `column` (el alta, un INSERT, no lo dispara) y comprueba la invariante de
    /// #77: la función devuelve `false` y la base NO queda con una fila a medias
    /// —el alta es una sola transacción, así que el fallo de un derivado revierte
    /// también el INSERT—. El próximo escaneo la ve como nueva y la reprocesa.
    fn un_fallo_de_un_derivado_revierte_toda_el_alta(column: &str, name: &str, sidecar: bool) {
        let tmp = Temp::new(name);
        let thumbs = tmp.0.join("thumbs");
        let db = Database::in_memory().unwrap();
        let foto = guardar(&tmp.0, "a.png", false, 0.0);
        if sidecar {
            escribir_sidecar(&foto, Some(4), &[]);
        }
        db.exec_for_test(&format!(
            "CREATE TEMP TRIGGER falla_{name} BEFORE UPDATE OF {column} ON media_items \
             BEGIN SELECT RAISE(ABORT, 'boom'); END;"
        ))
        .unwrap();

        assert!(!process_candidate(&db, &foto, "image", Some(&thumbs)));

        assert!(
            db.entry_with_mtime(foto.to_str().unwrap())
                .unwrap()
                .is_none(),
            "no debe quedar una fila parcial: el alta se revierte entera"
        );
    }

    #[test]
    fn si_falla_guardar_el_hash_no_queda_una_fila_parcial() {
        un_fallo_de_un_derivado_revierte_toda_el_alta("phash", "phash", false);
    }

    #[test]
    fn si_falla_guardar_el_puntaje_del_sidecar_no_queda_una_fila_parcial() {
        un_fallo_de_un_derivado_revierte_toda_el_alta("rating", "rating", true);
    }

    #[test]
    fn si_falla_guardar_la_ubicacion_no_queda_una_fila_parcial() {
        un_fallo_de_un_derivado_revierte_toda_el_alta("gps_checked", "gps", false);
    }

    /// Indexa una foto con puntaje 5, deja un sidecar con `rating`/`tags` dados y
    /// edita el contenido in situ (la firma del disco pasa a diferir). Devuelve
    /// lo necesario para llamar a `reconcile_entry`.
    fn foto_editada_con_sidecar(
        nombre: &str,
        rating: Option<u8>,
        tags: &[&str],
    ) -> (Temp, Database, PathBuf) {
        let tmp = Temp::new(nombre);
        let thumbs = tmp.0.join("thumbs");
        let db = Database::in_memory().unwrap();
        let foto = guardar(&tmp.0, "a.png", false, 0.0);
        assert!(process_candidate(&db, &foto, "image", Some(&thumbs)));
        db.set_rating(foto.to_str().unwrap(), Some(5)).unwrap();
        escribir_sidecar(&foto, rating, tags);
        // El sidecar es otro archivo: la firma de la foto sigue igual hasta editarla.
        guardar(&tmp.0, "a.png", true, 0.0);
        (tmp, db, foto)
    }

    #[test]
    fn una_firma_distinta_con_el_sidecar_vaciado_limpia_el_puntaje_al_reprocesar() {
        let (tmp, db, foto) = foto_editada_con_sidecar("recon-sidecar-vacio", None, &[]);

        // La firma distinta reencola la foto; el reproceso aplica su sidecar.
        assert!(reconcile_entry(&db, &foto, "image"));
        assert!(process_candidate(
            &db,
            &foto,
            "image",
            Some(&tmp.0.join("thumbs"))
        ));

        assert_eq!(puntaje(&db, &foto), None);
        // Ya reprocesada, la firma quedó al día.
        assert!(!reconcile_entry(&db, &foto, "image"));
    }

    #[test]
    fn una_firma_distinta_con_un_sidecar_con_puntaje_lo_aplica_al_reprocesar() {
        let (tmp, db, foto) = foto_editada_con_sidecar("recon-sidecar-tres", Some(3), &[]);

        assert!(reconcile_entry(&db, &foto, "image"));
        assert!(process_candidate(
            &db,
            &foto,
            "image",
            Some(&tmp.0.join("thumbs"))
        ));

        assert_eq!(puntaje(&db, &foto), Some(3));
    }

    /// Fija `XDG_CACHE_HOME` y lo restaura al soltarse (también si la prueba
    /// entra en pánico).
    struct CacheHome(Option<std::ffi::OsString>);

    impl CacheHome {
        fn fijar(dir: &Path) -> Self {
            let previo = std::env::var_os("XDG_CACHE_HOME");
            std::env::set_var("XDG_CACHE_HOME", dir);
            CacheHome(previo)
        }
    }

    impl Drop for CacheHome {
        fn drop(&mut self) {
            match &self.0 {
                Some(v) => std::env::set_var("XDG_CACHE_HOME", v),
                None => std::env::remove_var("XDG_CACHE_HOME"),
            }
        }
    }

    #[test]
    fn sin_carpeta_de_miniaturas_resuelta_reprocesar_tambien_regenera() {
        // Es la única prueba que lee XDG_CACHE_HOME (las demás pasan su carpeta
        // de miniaturas), así que fijarla no choca con otra en paralelo.
        let tmp = Temp::new("proc-regenera-none");
        let cache = tmp.0.join("cache");
        let _env = CacheHome::fijar(&cache);
        let thumbs = crate::indexer::thumbnail::get_thumbnails_dir().unwrap();
        assert!(thumbs.starts_with(&cache));
        let db = Database::in_memory().unwrap();
        let foto = guardar(&tmp.0, "a.png", false, 0.0);
        // Miniatura vieja en la cache del sistema (la de este XDG_CACHE_HOME).
        crate::indexer::thumbnail::generate_image_thumbnail_in(&foto, &thumbs).unwrap();
        let miniatura = crate::indexer::thumbnail::thumbnail_path_for(&foto, &thumbs);
        let antes = std::fs::read(&miniatura).unwrap();

        // Edición in situ y reproceso sin carpeta explícita (`None`).
        guardar(&tmp.0, "a.png", false, 3.0);
        assert!(process_candidate(&db, &foto, "image", None));

        assert_ne!(std::fs::read(&miniatura).unwrap(), antes);
    }

    /// Trigger que hace fallar todo `UPDATE` de `thumbnail_path`. El primer pase
    /// sobre una ruta nueva es un INSERT y no lo dispara; sólo un SEGUNDO pase
    /// pesado (el `ON CONFLICT DO UPDATE` de la escritura atómica) lo dispara.
    /// Así, un reproceso duplicado de la misma ruta se vuelve observable: ese
    /// `process_candidate` devuelve `false`.
    fn fallar_si_se_reprocesa_la_miniatura(db: &Database, name: &str) {
        db.exec_for_test(&format!(
            "CREATE TEMP TRIGGER segundo_pase_{name} AFTER UPDATE OF thumbnail_path ON media_items \
             BEGIN SELECT RAISE(ABORT, 'segundo procesamiento de la misma ruta'); END;"
        ))
        .unwrap();
    }

    #[test]
    fn un_segundo_escaneo_de_la_misma_ruta_sin_cambios_no_la_reprocesa() {
        let tmp = Temp::new("single-flight-secuencial");
        let thumbs = tmp.0.join("thumbs");
        let db = Database::in_memory().unwrap();
        let foto = guardar(&tmp.0, "a.png", false, 0.0);
        fallar_si_se_reprocesa_la_miniatura(&db, "seq");

        assert!(process_candidate(&db, &foto, "image", Some(&thumbs)));
        // Mismo archivo, misma firma: el segundo pase debe reconocer que la fila ya
        // está al día y salir como procesado sin tocar la miniatura ni la fila.
        assert!(
            process_candidate(&db, &foto, "image", Some(&thumbs)),
            "el segundo pase reprocesó la ruta en vez de reconocer la fila al día"
        );

        let (item, mtime) = db
            .entry_with_mtime(foto.to_str().unwrap())
            .unwrap()
            .expect("la fila debe existir");
        assert!(mtime.is_some());
        assert!(!item.thumbnail_path.is_empty());
    }

    #[test]
    fn dos_escaneos_concurrentes_de_la_misma_ruta_solo_procesan_una_vez() {
        let tmp = Temp::new("single-flight-concurrente");
        let thumbs = tmp.0.join("thumbs");
        let db = Database::in_memory().unwrap();
        let foto = guardar(&tmp.0, "a.png", false, 0.0);
        fallar_si_se_reprocesa_la_miniatura(&db, "conc");
        let barrera = std::sync::Barrier::new(2);

        let resultados: Vec<bool> = std::thread::scope(|s| {
            let hilos: Vec<_> = (0..2)
                .map(|_| {
                    s.spawn(|| {
                        barrera.wait();
                        process_candidate(&db, &foto, "image", Some(&thumbs))
                    })
                })
                .collect();
            hilos.into_iter().map(|h| h.join().unwrap()).collect()
        });

        assert_eq!(
            resultados,
            vec![true, true],
            "uno de los dos escaneos reprocesó la ruta ya procesada por el otro"
        );
        let (item, mtime) = db
            .entry_with_mtime(foto.to_str().unwrap())
            .unwrap()
            .expect("la fila debe existir");
        assert!(mtime.is_some(), "la fila debe quedar con su firma");
        assert!(
            std::path::Path::new(&item.thumbnail_path).exists(),
            "la miniatura de la fila debe existir en disco"
        );
    }

    // --- La descripción del sidecar (#88): se lee al escanear y se reconcilia ----

    /// Escribe el sidecar de `foto` con `dc:description` (o sin ella) y con el
    /// puntaje dado, como lo dejaría otra app.
    fn escribir_nota(foto: &Path, nota: Option<&str>, rating: Option<u8>) {
        use crate::indexer::xmp::{update_xmp, write_sidecar_atomic, SidecarEdit};
        let xml = update_xmp("", &SidecarEdit::Rating(rating));
        let xml = update_xmp(&xml, &SidecarEdit::Description(nota.map(str::to_string)));
        write_sidecar_atomic(foto, &xml).unwrap();
    }

    fn nota(db: &Database, foto: &Path) -> Option<String> {
        db.get_by_path(foto.to_str().unwrap())
            .unwrap()
            .unwrap()
            .description
    }

    fn fila(db: &Database, foto: &Path) -> MediaItem {
        db.get_by_path(foto.to_str().unwrap()).unwrap().unwrap()
    }

    #[test]
    fn escanear_una_imagen_con_sidecar_lee_su_descripcion_a_la_base() {
        let tmp = Temp::new("nota-alta");
        let thumbs = tmp.0.join("thumbs");
        let db = Database::in_memory().unwrap();
        let foto = guardar(&tmp.0, "a.png", false, 0.0);
        escribir_nota(&foto, Some("Cumpleaños de la abuela 🎂"), Some(4));

        assert!(process_candidate(&db, &foto, "image", Some(&thumbs)));

        assert_eq!(
            nota(&db, &foto).as_deref(),
            Some("Cumpleaños de la abuela 🎂")
        );
        assert_eq!(puntaje(&db, &foto), Some(4));
    }

    #[test]
    fn escanear_una_imagen_sin_nota_en_el_sidecar_deja_la_descripcion_en_null() {
        let tmp = Temp::new("nota-sin");
        let thumbs = tmp.0.join("thumbs");
        let db = Database::in_memory().unwrap();
        let foto = guardar(&tmp.0, "a.png", false, 0.0);
        escribir_nota(&foto, None, Some(2));

        assert!(process_candidate(&db, &foto, "image", Some(&thumbs)));

        assert_eq!(nota(&db, &foto), None);
    }

    #[test]
    fn escanear_una_imagen_sin_sidecar_deja_la_descripcion_en_null() {
        let tmp = Temp::new("nota-sin-sidecar");
        let thumbs = tmp.0.join("thumbs");
        let db = Database::in_memory().unwrap();
        let foto = guardar(&tmp.0, "a.png", false, 0.0);

        assert!(process_candidate(&db, &foto, "image", Some(&thumbs)));

        assert_eq!(nota(&db, &foto), None);
    }

    #[test]
    fn reprocesar_con_el_sidecar_sin_nota_limpia_la_descripcion_vieja() {
        let tmp = Temp::new("nota-reproc-limpia");
        let thumbs = tmp.0.join("thumbs");
        let db = Database::in_memory().unwrap();
        let foto = guardar(&tmp.0, "a.png", false, 0.0);
        escribir_nota(&foto, Some("vieja"), None);
        assert!(process_candidate(&db, &foto, "image", Some(&thumbs)));
        assert_eq!(nota(&db, &foto).as_deref(), Some("vieja"));
        // Otra app borró la nota: sidecar legible, sin `dc:description`.
        escribir_nota(&foto, None, None);
        invalidar_firma_guardada(&db, &foto);

        assert!(process_candidate(&db, &foto, "image", Some(&thumbs)));

        assert_eq!(nota(&db, &foto), None);
    }

    #[test]
    fn reprocesar_sin_sidecar_conserva_la_descripcion_de_la_cache() {
        let tmp = Temp::new("nota-reproc-conserva");
        let thumbs = tmp.0.join("thumbs");
        let db = Database::in_memory().unwrap();
        let foto = guardar(&tmp.0, "a.png", false, 0.0);
        assert!(process_candidate(&db, &foto, "image", Some(&thumbs)));
        db.set_description(foto.to_str().unwrap(), Some("en cache"))
            .unwrap();
        invalidar_firma_guardada(&db, &foto);

        assert!(process_candidate(&db, &foto, "image", Some(&thumbs)));

        assert_eq!(nota(&db, &foto).as_deref(), Some("en cache"));
    }

    #[test]
    fn apply_sidecar_to_cache_toma_la_descripcion_nueva_del_sidecar() {
        let tmp = Temp::new("nota-apply-cambia");
        let thumbs = tmp.0.join("thumbs");
        let db = Database::in_memory().unwrap();
        let foto = guardar(&tmp.0, "a.png", false, 0.0);
        assert!(process_candidate(&db, &foto, "image", Some(&thumbs)));
        db.set_description(foto.to_str().unwrap(), Some("vieja"))
            .unwrap();
        // Sólo difiere la nota: puntaje (ninguno) y tags (ninguno) coinciden.
        escribir_nota(&foto, Some("nueva"), None);
        let existing = fila(&db, &foto);

        apply_sidecar_to_cache(&db, &foto, "image", &existing).unwrap();

        let despues = fila(&db, &foto);
        assert_eq!(despues.description.as_deref(), Some("nueva"));
        assert_eq!(despues.rating, None);
    }

    #[test]
    fn apply_sidecar_to_cache_agrega_la_descripcion_a_una_fila_que_no_la_tenia() {
        let tmp = Temp::new("nota-apply-agrega");
        let thumbs = tmp.0.join("thumbs");
        let db = Database::in_memory().unwrap();
        let foto = guardar(&tmp.0, "a.png", false, 0.0);
        assert!(process_candidate(&db, &foto, "image", Some(&thumbs)));
        escribir_nota(&foto, Some("agregada"), None);
        let existing = fila(&db, &foto);
        assert_eq!(existing.description, None);

        apply_sidecar_to_cache(&db, &foto, "image", &existing).unwrap();

        assert_eq!(nota(&db, &foto).as_deref(), Some("agregada"));
    }

    #[test]
    fn apply_sidecar_to_cache_limpia_la_descripcion_si_el_sidecar_ya_no_la_tiene() {
        let tmp = Temp::new("nota-apply-limpia");
        let thumbs = tmp.0.join("thumbs");
        let db = Database::in_memory().unwrap();
        let foto = guardar(&tmp.0, "a.png", false, 0.0);
        assert!(process_candidate(&db, &foto, "image", Some(&thumbs)));
        db.set_description(foto.to_str().unwrap(), Some("vieja"))
            .unwrap();
        escribir_nota(&foto, None, None);
        let existing = fila(&db, &foto);

        apply_sidecar_to_cache(&db, &foto, "image", &existing).unwrap();

        assert_eq!(nota(&db, &foto), None);
    }

    #[test]
    fn apply_sidecar_to_cache_sin_diferencias_no_toca_la_fila() {
        let tmp = Temp::new("nota-apply-igual");
        let thumbs = tmp.0.join("thumbs");
        let db = Database::in_memory().unwrap();
        let foto = guardar(&tmp.0, "a.png", false, 0.0);
        escribir_nota(&foto, Some("igual"), Some(3));
        assert!(process_candidate(&db, &foto, "image", Some(&thumbs)));
        let existing = fila(&db, &foto);

        apply_sidecar_to_cache(&db, &foto, "image", &existing).unwrap();

        let despues = fila(&db, &foto);
        assert_eq!(despues.description, existing.description);
        assert_eq!(despues.rating, existing.rating);
        assert_eq!(despues.tags, existing.tags);
    }

    #[test]
    fn apply_sidecar_to_cache_ignora_lo_que_no_es_imagen() {
        let tmp = Temp::new("nota-apply-video");
        let thumbs = tmp.0.join("thumbs");
        let db = Database::in_memory().unwrap();
        let foto = guardar(&tmp.0, "a.png", false, 0.0);
        assert!(process_candidate(&db, &foto, "image", Some(&thumbs)));
        escribir_nota(&foto, Some("no debería copiarse"), None);
        let existing = fila(&db, &foto);

        apply_sidecar_to_cache(&db, &foto, "video", &existing).unwrap();

        assert_eq!(nota(&db, &foto), None);
    }

    /// El recorrido de `scan_directories` (reconciliar → procesar) sobre una
    /// carpeta, sin `Window`: es lo que hace el reindexado al terminar una
    /// importación. Devuelve cuántos candidatos reprocesó.
    fn reindexar(db: &Database, dir: &Path, thumbs: &Path) -> usize {
        let mut procesados = 0;
        for entry in WalkDir::new(dir)
            .into_iter()
            .filter_map(|e| e.ok())
            .filter(|e| e.file_type().is_file())
        {
            let path = entry.path();
            let media_type = if is_image(path) { "image" } else { "video" };
            if reconcile_entry(db, path, media_type) {
                assert!(process_candidate(db, path, media_type, Some(thumbs)));
                procesados += 1;
            }
        }
        procesados
    }

    #[test]
    fn el_reindexado_tras_importar_deja_lo_copiado_en_el_indice_sin_reprocesar_lo_que_ya_estaba() {
        let tmp = Temp::new("reindexado-importar");
        let thumbs = tmp.0.join("thumbs");
        let db = Database::in_memory().unwrap();
        let origen = tmp.0.join("tarjeta");
        std::fs::create_dir_all(&origen).unwrap();
        guardar(&origen, "a.png", false, 0.0);
        guardar(&origen, "b.png", false, 2.0);
        let destino = tmp.0.join("biblioteca/Importado");

        let r = crate::indexer::import::import_into(&db, &origen, &destino).unwrap();
        assert_eq!(r.copied, 2);
        assert_eq!(
            db.count().unwrap(),
            0,
            "importar no indexa: lo hace el escaneo"
        );

        assert_eq!(reindexar(&db, &destino, &thumbs), 2);
        assert_eq!(db.count().unwrap(), 2);
        let filtro = crate::indexer::database::MediaFilter {
            folder: Some("Importado".to_string()),
            ..Default::default()
        };
        assert_eq!(db.search(&filtro).unwrap().len(), 2);

        // Un segundo reindexado de la misma carpeta no reprocesa nada.
        assert_eq!(reindexar(&db, &destino, &thumbs), 0);
        assert_eq!(db.count().unwrap(), 2);
    }

    #[test]
    fn scan_paths_indexa_lo_nuevo_avisa_el_progreso_y_la_segunda_pasada_no_reprocesa() {
        let tmp = Temp::new("scan-paths");
        let thumbs = tmp.0.join("thumbs");
        let dir = tmp.0.join("fotos");
        std::fs::create_dir_all(&dir).unwrap();
        guardar(&dir, "a.png", false, 0.0);
        guardar(&dir, "b.png", false, 2.0);
        let db = Database::in_memory().unwrap();
        let avisos = std::sync::Mutex::new(Vec::<(usize, usize)>::new());
        let sumidero = |p: &ScanProgress| avisos.lock().unwrap().push((p.total_found, p.processed));

        let primera = scan_paths(&db, std::slice::from_ref(&dir), Some(&thumbs), sumidero).unwrap();

        assert_eq!(
            (primera.total_found, primera.processed, primera.errors),
            (2, 2, 0)
        );
        assert_eq!(db.count().unwrap(), 2);
        assert_eq!(avisos.lock().unwrap().last(), Some(&(2, 2)));

        avisos.lock().unwrap().clear();
        let segunda = scan_paths(&db, std::slice::from_ref(&dir), Some(&thumbs), sumidero).unwrap();

        assert_eq!((segunda.total_found, segunda.processed), (0, 0));
        assert_eq!(db.count().unwrap(), 2);
    }

    #[test]
    fn scan_paths_no_rellena_el_hash_de_imagenes_fuera_de_las_carpetas_escaneadas() {
        let tmp = Temp::new("scan-sin-backfill");
        let thumbs = tmp.0.join("thumbs");
        let otra = tmp.0.join("otra");
        let nueva = tmp.0.join("nueva");
        std::fs::create_dir_all(&otra).unwrap();
        std::fs::create_dir_all(&nueva).unwrap();
        let ajena = guardar(&otra, "ajena.png", false, 0.0);
        guardar(&nueva, "nueva.png", false, 2.0);
        let db = Database::in_memory().unwrap();
        alta(&db, &ajena, "image");
        assert_eq!(db.images_missing_phash().unwrap().len(), 1);

        scan_paths(&db, std::slice::from_ref(&nueva), Some(&thumbs), |_| {}).unwrap();

        // El relleno de la biblioteca entera es de `scan_directories`: un escaneo
        // acotado (la importación) no toca lo que está fuera de su carpeta.
        assert_eq!(
            db.images_missing_phash().unwrap(),
            vec![ajena.to_string_lossy().to_string()]
        );
    }

    // ── Identidad del archivo (#112): una foto nueva no hereda el sidecar de otra ──

    fn escribir_sidecar_con_identidad(
        foto: &Path,
        rating: Option<u8>,
        tags: &[&str],
        nota: Option<&str>,
        identity: Option<crate::indexer::xmp::FileIdentity>,
    ) {
        let meta = crate::indexer::xmp::XmpMetadata {
            rating,
            tags: tags.iter().map(|t| t.to_string()).collect(),
            description: nota.map(str::to_string),
            identity,
            ..crate::indexer::xmp::XmpMetadata::default()
        };
        crate::indexer::xmp::write_sidecar(foto, &meta).unwrap();
    }

    fn otra_identidad() -> Option<crate::indexer::xmp::FileIdentity> {
        Some(crate::indexer::xmp::FileIdentity { mtime: 1, size: 1 })
    }

    #[test]
    fn una_foto_nueva_en_la_ruta_de_una_borrada_no_hereda_puntaje_tags_ni_nota() {
        let tmp = Temp::new("ident-nueva-ajeno");
        let thumbs = tmp.0.join("thumbs");
        let db = Database::in_memory().unwrap();
        let foto = guardar(&tmp.0, "a.png", false, 0.0);
        // El `.xmp` quedó de la foto borrada: su identidad no es la de este archivo.
        escribir_sidecar_con_identidad(
            &foto,
            Some(5),
            &["Vieja"],
            Some("de la otra"),
            otra_identidad(),
        );

        assert!(process_candidate(&db, &foto, "image", Some(&thumbs)));

        let f = fila(&db, &foto);
        assert_eq!(f.rating, None, "heredó el puntaje de la foto anterior");
        assert!(f.tags.is_empty(), "heredó etiquetas: {:?}", f.tags);
        assert_eq!(f.description, None, "heredó la nota de la foto anterior");
    }

    #[test]
    fn un_sidecar_con_la_identidad_que_coincide_se_aplica_al_escanear() {
        let tmp = Temp::new("ident-nueva-propio");
        let thumbs = tmp.0.join("thumbs");
        let db = Database::in_memory().unwrap();
        let foto = guardar(&tmp.0, "a.png", false, 0.0);
        escribir_sidecar_con_identidad(
            &foto,
            Some(4),
            &["Mar"],
            Some("mía"),
            crate::indexer::xmp::FileIdentity::of(&foto),
        );

        assert!(process_candidate(&db, &foto, "image", Some(&thumbs)));

        let f = fila(&db, &foto);
        assert_eq!(f.rating, Some(4));
        assert_eq!(f.tags, vec!["Mar".to_string()]);
        assert_eq!(f.description.as_deref(), Some("mía"));
    }

    #[test]
    fn un_sidecar_viejo_sin_identidad_se_sigue_aplicando_al_escanear() {
        let tmp = Temp::new("ident-nueva-legacy");
        let thumbs = tmp.0.join("thumbs");
        let db = Database::in_memory().unwrap();
        let foto = guardar(&tmp.0, "a.png", false, 0.0);
        escribir_sidecar_con_identidad(&foto, Some(2), &["Playa"], Some("vieja nota"), None);

        assert!(process_candidate(&db, &foto, "image", Some(&thumbs)));

        let f = fila(&db, &foto);
        assert_eq!(f.rating, Some(2));
        assert_eq!(f.tags, vec!["Playa".to_string()]);
        assert_eq!(f.description.as_deref(), Some("vieja nota"));
    }

    #[test]
    fn apply_sidecar_to_cache_no_aplica_un_sidecar_de_otra_foto() {
        let tmp = Temp::new("ident-apply-ajeno");
        let thumbs = tmp.0.join("thumbs");
        let db = Database::in_memory().unwrap();
        let foto = guardar(&tmp.0, "a.png", false, 0.0);
        assert!(process_candidate(&db, &foto, "image", Some(&thumbs)));
        let ruta = foto.to_str().unwrap();
        db.set_rating(ruta, Some(2)).unwrap();
        db.set_tags(ruta, &["mia".to_string()]).unwrap();
        db.set_description(ruta, Some("mi nota")).unwrap();
        escribir_sidecar_con_identidad(&foto, Some(5), &["Vieja"], Some("ajena"), otra_identidad());
        let existing = fila(&db, &foto);

        apply_sidecar_to_cache(&db, &foto, "image", &existing).unwrap();

        let f = fila(&db, &foto);
        assert_eq!(f.rating, Some(2));
        assert_eq!(f.tags, vec!["mia".to_string()]);
        assert_eq!(f.description.as_deref(), Some("mi nota"));
    }

    #[test]
    fn apply_sidecar_to_cache_aplica_un_sidecar_con_la_identidad_que_coincide() {
        let tmp = Temp::new("ident-apply-propio");
        let thumbs = tmp.0.join("thumbs");
        let db = Database::in_memory().unwrap();
        let foto = guardar(&tmp.0, "a.png", false, 0.0);
        assert!(process_candidate(&db, &foto, "image", Some(&thumbs)));
        let actual = crate::indexer::xmp::FileIdentity::of(&foto);
        escribir_sidecar_con_identidad(&foto, Some(5), &["Nueva"], Some("n"), actual);
        let existing = fila(&db, &foto);

        apply_sidecar_to_cache(&db, &foto, "image", &existing).unwrap();

        let f = fila(&db, &foto);
        assert_eq!(f.rating, Some(5));
        assert_eq!(f.tags, vec!["Nueva".to_string()]);
    }

    #[test]
    fn tras_una_edicion_in_situ_la_fila_conserva_puntaje_y_tags_aunque_el_sidecar_quede_ajeno() {
        let tmp = Temp::new("ident-in-situ");
        let thumbs = tmp.0.join("thumbs");
        let db = Database::in_memory().unwrap();
        let foto = guardar(&tmp.0, "a.png", false, 0.0);
        assert!(process_candidate(&db, &foto, "image", Some(&thumbs)));
        let ruta = foto.to_str().unwrap();
        db.set_rating(ruta, Some(3)).unwrap();
        db.set_tags(ruta, &["Mar".to_string()]).unwrap();
        // El sidecar se escribió con la identidad de antes de la edición...
        escribir_sidecar_con_identidad(
            &foto,
            Some(3),
            &["Mar"],
            None,
            crate::indexer::xmp::FileIdentity::of(&foto),
        );
        // ... y otra app edita el archivo in situ: cambia tamaño y mtime.
        std::fs::write(&foto, {
            let mut b = std::fs::read(&foto).unwrap();
            b.extend_from_slice(&[0u8; 16]);
            b
        })
        .unwrap();
        invalidar_firma_guardada(&db, &foto);

        let _ = process_candidate(&db, &foto, "image", Some(&thumbs));

        let f = fila(&db, &foto);
        assert_eq!(f.rating, Some(3), "se perdió el puntaje de la base");
        assert_eq!(f.tags, vec!["Mar".to_string()], "se perdieron los tags");
    }
    #[test]
    fn un_reemplazo_del_archivo_antes_de_tomar_el_candado_no_indexa_con_la_identidad_vieja() {
        let tmp = Temp::new("reemplazo-durante");
        let thumbs = tmp.0.join("thumbs");
        let db = Database::in_memory().unwrap();
        let foto = guardar(&tmp.0, "a.png", false, 0.0);
        let antes = crate::indexer::xmp::FileIdentity::of(&foto).unwrap();
        // El sidecar que declara la identidad VIEJA del archivo: si el escaneo la
        // diera por vigente, lo aplicaría al contenido nuevo.
        escribir_sidecar_con_identidad(&foto, Some(5), &["Vieja"], None, Some(antes));

        let resultado = std::thread::scope(|s| {
            // Quien reemplaza la foto sostiene el candado por ruta: el escaneo captura
            // la firma vieja, queda esperando el candado, y el archivo cambia antes de
            // que pueda seguir. Sin dormir: se espera a que el hilo esté bloqueado.
            with_path_lock(&foto, || {
                let escaneo = s.spawn(|| process_candidate(&db, &foto, "image", Some(&thumbs)));
                let limite = std::time::Instant::now() + std::time::Duration::from_secs(30);
                while crate::indexer::path_locks::esperando(&foto) == 0 {
                    assert!(
                        std::time::Instant::now() < limite,
                        "el escaneo nunca llegó al candado"
                    );
                    std::thread::yield_now();
                }
                // Otro contenido, de otro tamaño: la identidad del archivo cambia.
                DynamicImage::ImageRgb8(ImageBuffer::from_pixel(37, 29, Rgb([9, 99, 199])))
                    .save(&foto)
                    .unwrap();
                assert_ne!(
                    crate::indexer::xmp::FileIdentity::of(&foto),
                    Some(antes),
                    "el reemplazo tiene que cambiar la identidad"
                );
                escaneo
            })
            .join()
            .unwrap()
        });

        // El procesamiento se abandona: no se indexa nada con la identidad vieja, y el
        // próximo escaneo lo reprocesa con la firma correcta.
        assert!(
            !resultado,
            "un archivo reemplazado en vuelo no se da por procesado"
        );
        assert!(
            db.get_by_path(foto.to_str().unwrap()).unwrap().is_none(),
            "no debe quedar una fila con la firma del contenido anterior"
        );
    }

    #[test]
    fn el_escaneo_no_aplica_ni_toca_el_sidecar_de_otra_foto_en_un_alta() {
        let tmp = Temp::new("pertenencia-ajena");
        let thumbs = tmp.0.join("thumbs");
        let db = Database::in_memory().unwrap();
        let foto = guardar(&tmp.0, "a.png", false, 0.0);
        escribir_sidecar_con_identidad(&foto, Some(5), &["Vieja"], None, otra_identidad());
        let antes = crate::indexer::xmp::read_sidecar_raw(&foto).unwrap();

        assert!(process_candidate(&db, &foto, "image", Some(&thumbs)));

        assert_eq!(fila(&db, &foto).rating, None, "no hereda el puntaje ajeno");
        assert_eq!(
            crate::indexer::xmp::read_sidecar_raw(&foto).unwrap(),
            antes,
            "un alta nunca re-sella ni destruye el `.xmp` de otra foto"
        );
    }

    #[test]
    fn process_candidate_resella_el_sidecar_de_una_foto_rastreada_editada_in_situ_y_aplica_su_metadata(
    ) {
        let tmp = Temp::new("resellado");
        let thumbs = tmp.0.join("thumbs");
        let db = Database::in_memory().unwrap();
        let foto = guardar(&tmp.0, "a.png", false, 0.0);
        assert!(process_candidate(&db, &foto, "image", Some(&thumbs)));
        // Sidecar de la galería, estampado con la identidad de ANTES de la edición, con
        // metadata que la fila todavía no tiene.
        escribir_sidecar_con_identidad(
            &foto,
            Some(5),
            &["Nueva"],
            None,
            crate::indexer::xmp::FileIdentity::of(&foto),
        );
        // Otra app edita el archivo in situ: cambia tamaño y mtime.
        std::fs::write(&foto, {
            let mut b = std::fs::read(&foto).unwrap();
            b.extend_from_slice(&[0u8; 16]);
            b
        })
        .unwrap();

        assert!(process_candidate(&db, &foto, "image", Some(&thumbs)));

        let id_actual = crate::indexer::xmp::FileIdentity::of(&foto);
        let sellado = crate::indexer::xmp::parse_xmp(
            &crate::indexer::xmp::read_sidecar_raw(&foto)
                .unwrap()
                .unwrap(),
        )
        .identity;
        assert_eq!(sellado, id_actual, "el sidecar quedó re-sellado al archivo");
        let f = fila(&db, &foto);
        assert_eq!(
            f.rating,
            Some(5),
            "la metadata se aplica en la misma pasada"
        );
        assert_eq!(f.tags, vec!["Nueva".to_string()]);
    }

    // ── Re-sellado: fallos que no deben perder la pertenencia del sidecar (#112) ──

    /// Hace que el `.xmp` de la foto sea ilegible sin `chmod`: un directorio en su ruta
    /// (`read_to_string` da un error que no es `NotFound`).
    fn volver_ilegible_el_sidecar(foto: &Path) {
        std::fs::create_dir(crate::indexer::xmp::sidecar_path(foto)).unwrap();
    }

    /// Edita el archivo in situ: cambia tamaño y mtime, o sea su identidad.
    fn editar_in_situ(foto: &Path) {
        let mut b = std::fs::read(foto).unwrap();
        b.extend_from_slice(&[0u8; 16]);
        std::fs::write(foto, b).unwrap();
    }

    #[test]
    fn un_sidecar_ilegible_no_se_toma_por_no_hay_sidecar_al_resellar() {
        let tmp = Temp::new("resello-ilegible-unit");
        let foto = guardar(&tmp.0, "a.png", false, 0.0);
        volver_ilegible_el_sidecar(&foto);
        let fila_id = crate::indexer::xmp::FileIdentity { mtime: 1, size: 1 };
        let actual = crate::indexer::xmp::FileIdentity { mtime: 2, size: 2 };

        let resultado = restamp_tracked_sidecar(&foto, Some(fila_id), actual);

        assert!(
            matches!(resultado, RestampOutcome::Failed),
            "un `.xmp` ilegible es un re-sellado pendiente, no un «no hay nada que hacer»"
        );
    }

    #[test]
    fn la_ausencia_de_sidecar_no_es_un_fallo_de_resellado() {
        let tmp = Temp::new("resello-sin-sidecar-unit");
        let foto = guardar(&tmp.0, "a.png", false, 0.0);
        let fila_id = crate::indexer::xmp::FileIdentity { mtime: 1, size: 1 };
        let actual = crate::indexer::xmp::FileIdentity { mtime: 2, size: 2 };

        assert!(matches!(
            restamp_tracked_sidecar(&foto, Some(fila_id), actual),
            RestampOutcome::Unchanged
        ));
    }

    #[test]
    fn una_foto_rastreada_editada_in_situ_con_el_sidecar_ilegible_no_avanza_la_firma() {
        let tmp = Temp::new("resello-ilegible-extremo");
        let thumbs = tmp.0.join("thumbs");
        let db = Database::in_memory().unwrap();
        let foto = guardar(&tmp.0, "a.png", false, 0.0);
        assert!(process_candidate(&db, &foto, "image", Some(&thumbs)));
        let (item_a, mtime_a) = db
            .entry_with_mtime(foto.to_str().unwrap())
            .unwrap()
            .unwrap();
        escribir_sidecar_con_identidad(
            &foto,
            Some(5),
            &["Mia"],
            None,
            crate::indexer::xmp::FileIdentity::of(&foto),
        );
        // Otra app edita el archivo in situ y el `.xmp` queda ilegible un momento.
        editar_in_situ(&foto);
        let sidecar = crate::indexer::xmp::sidecar_path(&foto);
        let propio = std::fs::read_to_string(&sidecar).unwrap();
        std::fs::remove_file(&sidecar).unwrap();
        volver_ilegible_el_sidecar(&foto);

        assert!(
            !process_candidate(&db, &foto, "image", Some(&thumbs)),
            "un re-sellado pendiente abandona el procesamiento"
        );

        let (item, mtime) = db
            .entry_with_mtime(foto.to_str().unwrap())
            .unwrap()
            .unwrap();
        assert_eq!(mtime, mtime_a, "la firma guardada no avanza");
        assert_eq!(item.file_size, item_a.file_size, "ni el tamaño guardado");

        // Converge: vuelve a ser legible y el siguiente escaneo lo re-sella.
        std::fs::remove_dir(&sidecar).unwrap();
        std::fs::write(&sidecar, propio).unwrap();
        assert!(process_candidate(&db, &foto, "image", Some(&thumbs)));
        let sellado = crate::indexer::xmp::parse_xmp(
            &crate::indexer::xmp::read_sidecar_raw(&foto)
                .unwrap()
                .unwrap(),
        )
        .identity;
        assert_eq!(sellado, crate::indexer::xmp::FileIdentity::of(&foto));
        assert_eq!(fila(&db, &foto).rating, Some(5));
    }

    #[test]
    fn si_falla_el_commit_de_la_fila_el_sidecar_vuelve_a_su_contenido_previo() {
        use crate::indexer::edits::EditSettings;
        let tmp = Temp::new("resello-rollback");
        let thumbs = tmp.0.join("thumbs");
        let db = Database::in_memory().unwrap();
        let foto = guardar(&tmp.0, "a.png", false, 0.0);
        assert!(process_candidate(&db, &foto, "image", Some(&thumbs)));
        let identidad_a = crate::indexer::xmp::FileIdentity::of(&foto);
        let edicion = EditSettings {
            rotation: 90,
            brightness: 1.25,
            ..EditSettings::default()
        };
        let meta = crate::indexer::xmp::XmpMetadata {
            rating: Some(4),
            develop: Some(edicion),
            identity: identidad_a,
            ..crate::indexer::xmp::XmpMetadata::default()
        };
        crate::indexer::xmp::write_sidecar(&foto, &meta).unwrap();
        let previo = crate::indexer::xmp::read_sidecar_raw(&foto)
            .unwrap()
            .unwrap();
        // Edición in situ: la identidad del archivo pasa a B. Y el commit de la fila falla.
        editar_in_situ(&foto);
        assert_ne!(crate::indexer::xmp::FileIdentity::of(&foto), identidad_a);
        db.exec_for_test("PRAGMA query_only = ON;").unwrap();

        assert!(!process_candidate(&db, &foto, "image", Some(&thumbs)));

        let en_disco = crate::indexer::xmp::read_sidecar_raw(&foto)
            .unwrap()
            .unwrap();
        let parseado = crate::indexer::xmp::parse_xmp(&en_disco);
        assert_eq!(
            parseado.identity, identidad_a,
            "el sidecar no se queda estampado con la identidad nueva mientras la fila sigue en la vieja"
        );
        assert_eq!(
            parseado.develop,
            Some(edicion),
            "conserva su árbol de edición"
        );
        assert_eq!(en_disco, previo, "contenido idéntico al previo");

        // Converge: con la base escribible, el siguiente escaneo re-sella y commitea.
        db.exec_for_test("PRAGMA query_only = OFF;").unwrap();
        assert!(process_candidate(&db, &foto, "image", Some(&thumbs)));
        let sellado = crate::indexer::xmp::parse_xmp(
            &crate::indexer::xmp::read_sidecar_raw(&foto)
                .unwrap()
                .unwrap(),
        );
        assert_eq!(
            sellado.identity,
            crate::indexer::xmp::FileIdentity::of(&foto)
        );
        assert_eq!(sellado.develop, Some(edicion));
    }
}
