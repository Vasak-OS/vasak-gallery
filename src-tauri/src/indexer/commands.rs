use crate::indexer::albums;
use crate::indexer::capture_date;
use crate::indexer::database::{Album, Database, GeolocatedItem, MediaFilter, MediaItem};
use crate::indexer::edits::EditSettings;
use crate::indexer::import;
use crate::indexer::path_locks::with_path_lock;
use crate::indexer::phash;
use crate::indexer::photo_info::{read_photo_metadata, PhotoMetadata};
use crate::indexer::scanner::{scan_media_directories, ScanProgress};
use crate::indexer::tag_tree::{self, TagNode};
use crate::indexer::xmp::{self, SidecarEdit};
use once_cell::sync::Lazy;
use serde::{Deserialize, Serialize};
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

/// El recuento de una importación que va al frontend por el evento
/// `import_completed`.
#[derive(Debug, Serialize, Clone)]
pub struct ImportResponse {
    pub destination: String,
    pub copied: usize,
    pub skipped: usize,
    pub errors: usize,
}

/// Importa media desde una carpeta de origen (una tarjeta, una cámara montada o
/// una carpeta cualquiera) a una carpeta nueva de la biblioteca, y reindexa sólo
/// lo copiado al terminar. Corre en segundo plano y avisa por eventos:
/// `import_completed` con el recuento (copiados, salteados por ya estar
/// indexados, errores), o `import_failed` con el mensaje de error. El
/// reindexado emite además los `scan_progress`/`scan_completed` de siempre, así
/// la interfaz muestra el avance con la misma mecánica que un escaneo.
#[tauri::command]
pub fn import_media(window: tauri::Window, source: String) -> Result<(), String> {
    // La carpeta de la biblioteca se resuelve antes de lanzar la tarea, para
    // poder devolver el error de una vez si el sistema no tiene carpeta de
    // imágenes.
    let library_root = import::default_library_root()?;
    tauri::async_runtime::spawn(async move {
        let db = get_db();
        // La carpeta de miniaturas y la emisión del avance se resuelven acá y se
        // le pasan al núcleo testeable `import_and_reindex`, que copia y reindexa
        // sólo lo copiado reusando el escaneo (saltea por firma lo ya indexado).
        let thumbnails_dir = crate::indexer::thumbnail::get_thumbnails_dir().ok();
        let result = import::import_and_reindex(
            db,
            Path::new(&source),
            &library_root,
            thumbnails_dir.as_deref(),
            |progress| {
                let _ = window.emit("scan_progress", progress.clone());
            },
        );
        match result {
            Ok(outcome) => {
                let _ = window.emit(
                    "import_completed",
                    ImportResponse {
                        destination: outcome.destination.to_string_lossy().to_string(),
                        copied: outcome.copied,
                        skipped: outcome.skipped,
                        errors: outcome.errors,
                    },
                );
            }
            Err(e) => {
                eprintln!("Import error: {}", e);
                let _ = window.emit("import_failed", e);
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

/// Las sugerencias de etiquetas para el autocompletado del campo de búsqueda:
/// las etiquetas del índice que mejor coinciden con `prefix`, a lo sumo `limit`
/// (8 si no se pide). Es sólo lectura del índice: no toca el disco ni los
/// sidecars.
///
/// Corre en un hilo aparte: se pide en cada tecla y `tag_counts` recorre el JSON
/// de todas las filas con etiquetas con el mutex de la conexión tomado, así que
/// en el hilo principal clavaría la interfaz al escribir (como los otros
/// recorridos pesados de este archivo).
#[tauri::command]
pub async fn search_suggestions(
    prefix: String,
    limit: Option<usize>,
) -> Result<Vec<String>, String> {
    tauri::async_runtime::spawn_blocking(move || {
        get_db()
            .tag_suggestions(&prefix, limit.unwrap_or(8))
            .map_err(|e| format!("Database error: {e}"))
    })
    .await
    .map_err(|e| format!("Error en la búsqueda de sugerencias: {e}"))?
}

/// Escribe el sidecar y actualiza la cache como una unidad, para que nunca
/// queden desincronizados. El orden es: el sidecar (la fuente de verdad, que
/// viaja con la foto) primero y la cache después. Si falla el sidecar, la cache
/// no se toca. Si falla la cache **después** de escribir el sidecar, se
/// **revierte el sidecar** a su contenido previo (o se borra si no existía) y se
/// devuelve el error: así el par (sidecar, cache) se mueve junto o no se mueve.
///
/// La edición preserva el resto del árbol XMP (`update_xmp`): poner estrellas no
/// borra las etiquetas ni las regiones de caras de digiKam, y viceversa.
///
/// Toda la secuencia —escribir el sidecar, actualizar la cache y, si hace falta,
/// revertir— corre bajo el candado por ruta de [`with_path_lock`], el mismo que
/// toma el escaneo al aplicar un sidecar a la cache. Así el escaneo nunca lee el
/// sidecar transitorio (el valor sin confirmar que existe entre la escritura y la
/// reversión) para copiarlo al índice: espera a que la reversión termine y ve el
/// valor revertido.
///
/// `cache_update` se recibe como cierre para poder probar el camino de fallo sin
/// una base que falle de verdad.
fn commit_sidecar_edit(
    db: &Database,
    image_path: &Path,
    edit: SidecarEdit,
    cache_update: impl FnOnce() -> Result<(), String>,
) -> Result<(), String> {
    commit_sidecar_change(
        db,
        image_path,
        |_previous| Ok(Some((edit, ()))),
        |()| cache_update(),
    )
    .map(|_changed| ())
}

/// Como [`commit_sidecar_edit`], pero la edición se **calcula a partir del
/// sidecar actual**, leído bajo el candado. `plan` recibe el XML previo (o `None`
/// si no hay sidecar) y devuelve la edición junto con el dato que la cache
/// necesita, o `None` si no hay nada que cambiar. Lo usa la reescritura en lote
/// de etiquetas: tiene que transformar lo que el sidecar tiene **ahora** —la
/// fuente de verdad— y no una foto vieja de la cache, que otra aplicación pudo
/// haber dejado atrás. Devuelve si hubo cambios que escribir.
fn commit_sidecar_change<T>(
    db: &Database,
    image_path: &Path,
    plan: impl FnOnce(Option<&str>) -> Result<Option<(SidecarEdit, T)>, String>,
    cache_update: impl FnOnce(&T) -> Result<(), String>,
) -> Result<bool, String> {
    with_path_lock(image_path, || {
        let key = image_path.to_str().unwrap_or("");
        // La identidad del archivo que está AHORA en esta ruta, para estamparla en el
        // sidecar. Cada escritura re-sella el `vsk:FileId` a esta identidad (modelo
        // convergente, #112): tras guardar, el sidecar coincide con el archivo y todos
        // los lectores lo reconocen como propio con la regla simple `id == id`.
        let current_id = xmp::FileIdentity::of(image_path);

        // La identidad contra la que se decide la pertenencia: la que la fila REGISTRÓ del
        // archivo (modelo convergente, #112), y si no hay fila, la del archivo actual. Es la
        // MISMA política que usan los lectores (`xmp::comparison_identity`), acá reusando
        // `current_id` para no repetir el `stat`. Una edición externa in situ cambia el
        // archivo pero NO re-indexa la fila, así que la fila sigue registrando la identidad
        // vieja —la misma con la que quedó estampado el `vsk:FileId` del sidecar propio—, y
        // coinciden. Una ruta reusada tras la papelera (que limpió la fila) arranca con una
        // fila nueva registrada con la identidad del archivo nuevo, que NO coincide con el
        // `vsk:FileId` del `.xmp` de la otra foto. Un error de índice no es «sin fila»: se
        // propaga, para no descartar por una lectura fallida el árbol de una foto propia.
        let recorded = db
            .recorded_file_identity(key)
            .map_err(|e| format!("No se pudo leer el índice: {e}"))?;
        let comparison = recorded.map(xmp::FileIdentity::from_pair).or(current_id);

        // El texto crudo previo, distinguiendo «no hay sidecar» de un error de
        // lectura: un sidecar ilegible no se pisa, se propaga el error.
        let previous = xmp::read_sidecar_raw(image_path)
            .map_err(|e| format!("No se pudo leer el sidecar XMP: {e}"))?;

        // ¿El sidecar que hay es de ESTA foto? Lo es si su `vsk:FileId` coincide con la
        // identidad de comparación. Si coincide, se conserva su árbol y se edita preservando
        // el resto. Si NO coincide —un `.xmp` ajeno en una ruta reusada— su árbol se descarta:
        // la foto nueva no hereda puntaje, etiquetas ni ediciones, y la escritura parte de
        // cero estampando la identidad de comparación —que en una ruta reusada es la de la
        // fila nueva, igual a la del archivo actual (#112).
        let effective: Option<&str> = match &previous {
            Some(xml) => {
                let sidecar_id = xmp::parse_xmp(xml).identity;
                if xmp::sidecar_belongs(sidecar_id, comparison) {
                    previous.as_deref()
                } else {
                    None
                }
            }
            None => None,
        };

        let Some((edit, data)) = plan(effective)? else {
            return Ok(false);
        };

        let base = effective.unwrap_or("");
        // Estampa la MISMA identidad con la que se decide la pertenencia (`comparison`: la
        // registrada por la fila si existe, el archivo vivo si no), no `current_id`. Así el
        // sidecar escrito pertenece a la fila que lo gobierna y un segundo guardado —o un
        // lector— lo reconoce como propio sin esperar al re-sellado del escaneo. El escaneo
        // converge después fila+sidecar al archivo vivo cuando la firma cambió (#112).
        let new_xml = match comparison {
            Some(id) => xmp::update_xmp_stamped(base, &edit, id),
            None => xmp::update_xmp(base, &edit),
        };
        xmp::write_sidecar_atomic(image_path, &new_xml)
            .map_err(|e| format!("No se pudo escribir el sidecar XMP: {e}"))?;

        // Revierte el sidecar a su contenido previo (o lo borra si no había) cuando la
        // actualización de la cache falla, para no dejar el par sidecar/cache
        // desincronizado. El candado por ruta mantiene toda la ventana (escribir → cache
        // → revertir) cerrada al escaneo, que toma el mismo candado antes de leer el
        // sidecar; por eso nunca copia al índice un valor transitorio.
        if let Err(cache_err) = cache_update(&data) {
            let restore = match &previous {
                Some(xml) => xmp::write_sidecar_atomic(image_path, xml),
                None => match std::fs::remove_file(xmp::sidecar_path(image_path)) {
                    // Que ya no esté es el resultado buscado.
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
                    other => other,
                },
            };
            return match restore {
                Ok(()) => Err(cache_err),
                // Falló la cache y además la reversión: el sidecar quedó con el
                // valor nuevo y la cache con el viejo. Se reporta junto, para que
                // no pase por un fallo limpio que dejó todo como estaba.
                Err(rollback_err) => Err(format!(
                    "{cache_err}; además no se pudo revertir el sidecar: {rollback_err}"
                )),
            };
        }
        Ok(true)
    })
}

/// Fija el puntaje (0–5) de una imagen. Escribe el sidecar XMP preservando el
/// resto del documento —tags, jerarquías y demás propiedades— y refleja el
/// puntaje en la cache del índice, de forma transaccional ([`commit_sidecar_edit`]).
#[tauri::command]
pub fn set_rating(path: String, rating: Option<u8>) -> Result<(), String> {
    if let Some(value) = rating {
        if value > 5 {
            return Err(format!("El puntaje debe estar entre 0 y 5, llegó {value}"));
        }
    }

    commit_sidecar_edit(
        get_db(),
        Path::new(&path),
        SidecarEdit::Rating(rating),
        || {
            get_db()
                .set_rating(&path, rating)
                .map_err(|e| format!("Database error: {e}"))
        },
    )
}

/// Fija las etiquetas de una imagen. Normaliza por tramos y como lista (recorta
/// cada nivel de la jerarquía, descarta vacíos, quita duplicados), escribe el
/// sidecar XMP preservando el resto del documento —el puntaje y las demás
/// propiedades— y actualiza la cache, de forma transaccional.
#[tauri::command]
pub fn set_tags(path: String, tags: Vec<String>) -> Result<(), String> {
    let tags = tag_tree::normalize_tag_list(tags);

    commit_sidecar_edit(
        get_db(),
        Path::new(&path),
        SidecarEdit::Tags(tags.clone()),
        || {
            get_db()
                .set_tags(&path, &tags)
                .map_err(|e| format!("Database error: {e}"))
        },
    )
}

/// Fija la descripción o nota libre de una imagen. La normaliza (saca caracteres
/// que XML no admite y recorta los extremos); una nota en blanco se vuelve `None`
/// y **limpia** el campo. Escribe `dc:description` en el sidecar XMP preservando
/// el resto del documento —puntaje, tags, fecha y demás propiedades— y refleja la
/// nota en la cache, de forma transaccional ([`commit_sidecar_edit`]).
///
/// Devuelve la nota **tal como quedó guardada** (ya normalizada), para que el
/// front muestre y propague ese valor canónico y no el texto crudo que mandó: si
/// no, un carácter que XML no admite (p. ej. un tabulador vertical) se vería en la
/// galería aunque en el sidecar y la cache se haya guardado sin él.
#[tauri::command]
pub fn set_description(
    path: String,
    description: Option<String>,
) -> Result<Option<String>, String> {
    set_description_impl(get_db(), &path, description)
}

/// El cuerpo de [`set_description`] con la base recibida, para poder probarlo
/// sin la base global (mismo patrón que `find_duplicate_groups_impl`).
fn set_description_impl(
    db: &Database,
    path: &str,
    description: Option<String>,
) -> Result<Option<String>, String> {
    let description = xmp::normalize_description(description.as_deref());

    commit_sidecar_edit(
        db,
        Path::new(path),
        SidecarEdit::Description(description.clone()),
        || {
            db.set_description(path, description.as_deref())
                .map_err(|e| format!("Database error: {e}"))
        },
    )?;

    Ok(description)
}

/// Lee los parámetros de edición no destructiva de una imagen desde su sidecar
/// XMP. Si no tiene ediciones (o las que tenía equivalen a no editar) devuelve los
/// parámetros neutros, que el front interpreta como «sin editar»: muestra el
/// original. Es una lectura tolerante: un sidecar ilegible se trata como sin
/// ediciones (no rompe la apertura de la foto).
/// Lee el sidecar de `path` con la MISMA política de pertenencia que la escritura (#112,
/// modelo convergente): pertenece si su `vsk:FileId` coincide con la identidad que la fila
/// registró del archivo (`xmp::comparison_identity`), y si no hay fila, con la del archivo.
/// Usar la identidad de la fila —y no sólo la del archivo vivo— cierra la ventana entre una
/// edición in situ y el re-escaneo: en ella el archivo ya cambió pero la fila todavía
/// registra la identidad vieja, la misma del sidecar propio, así que se reconocen sus
/// ediciones (si se comparara contra el archivo, el visor/export las perdería y el editor
/// desincronizaría su baseline). Un `.xmp` de otra foto que reusó la ruta no coincide con la
/// fila nueva y queda ajeno. Lo usan los lectores de a una foto (visor, edición, export).
///
/// La fila y el sidecar se leen bajo el MISMO candado por ruta que usa la escritura y el
/// re-sellado del escaneo, para ver un estado coherente: sin él, un lector podría ver la
/// identidad vieja de la fila junto al sidecar ya re-sellado (o el estado transitorio que
/// una reversión deshace).
fn read_sidecar_owned_for(db: &Database, path: &Path) -> Result<xmp::SidecarRead, String> {
    let key = path.to_str().unwrap_or("");
    with_path_lock(path, || {
        let recorded = db
            .recorded_file_identity(key)
            .map_err(|e| format!("No se pudo leer el índice de '{}': {e}", path.display()))?;
        xmp::read_sidecar_owned(path, xmp::comparison_identity(recorded, path))
            .map_err(|e| format!("No se pudo leer el sidecar de '{}': {e}", path.display()))
    })
}

/// Lee las ediciones de una foto. Despacha la lectura fuera del hilo principal (como
/// `render_edited_preview`): toma el candado por ruta, y si un escaneo está reprocesando
/// esa misma foto tiene ese candado, así que esperarlo en el hilo principal trabaría la
/// interfaz. Para el front es transparente (toda invocación de Tauri ya es asíncrona).
#[tauri::command]
pub async fn get_edits(path: String) -> Result<EditSettings, String> {
    tauri::async_runtime::spawn_blocking(move || get_edits_impl(&path))
        .await
        .map_err(|e| format!("No se pudo leer las ediciones: {e}"))?
}

/// El cuerpo de [`get_edits`], sincrónico, para probarlo sin el runtime de Tauri.
fn get_edits_impl(path: &str) -> Result<EditSettings, String> {
    // Un error de LECTURA del sidecar no es «sin ediciones». Si se tratara como
    // neutro, el editor tomaría ese neutro como su baseline guardada y, al
    // guardar, pisaría las ediciones reales que el sidecar sí tenía. Por eso se
    // propaga el error; un sidecar ausente (`Ok(None)`) sí es neutro.
    // Sólo se aplican las ediciones de un sidecar que PERTENECE a esta foto: si otra
    // foto ocupó esta ruta, su sidecar viejo no coincide en identidad y se ignora (se
    // muestra el original), para no heredar las ediciones de la foto anterior.
    let develop = match read_sidecar_owned_for(get_db(), Path::new(path))? {
        xmp::SidecarRead::Owned(meta) => meta.develop.unwrap_or_default(),
        xmp::SidecarRead::Absent | xmp::SidecarRead::Foreign(_) => EditSettings::default(),
    };
    Ok(develop.normalize())
}

/// Mensaje de conflicto de concurrencia optimista al guardar ediciones: el
/// `vsk:Develop` del sidecar cambió entre que el editor lo cargó y el guardado,
/// así que guardar pisaría un cambio que el editor no vio.
pub(crate) const EDITS_CONFLICT_MSG: &str =
    "Las ediciones cambiaron en disco desde que se abrió el editor; recargá las \
     ediciones antes de guardar para no pisar un cambio reciente.";

/// La forma canónica de una baseline para compararla en la concurrencia optimista.
/// Una edición que no cambia nada (identidad, con la tolerancia de `is_identity`)
/// se colapsa a lo neutro —igual que `set_edits`, que para ella **no** deja un
/// `vsk:Develop` en el sidecar—; el resto se normaliza. Así los dos lados de la
/// comparación viven en el mismo espacio: una edición casi-neutra que el editor
/// cargó (p.ej. `brightness` 1.00005, que `is_identity` tolera) no finge un
/// conflicto contra un sidecar que, por ser identidad, no guardó nada.
fn canonical_baseline(settings: EditSettings) -> EditSettings {
    if settings.is_identity() {
        EditSettings::default()
    } else {
        settings.normalize()
    }
}

/// Fija los parámetros de edición no destructiva de una imagen. Normaliza antes de
/// guardar; unos parámetros que equivalen a no editar **limpian** el campo (no
/// dejan un `vsk:Develop` inútil en el sidecar) y el original vuelve a mostrarse
/// tal cual. Escribe `vsk:Develop` en el sidecar XMP preservando el resto del
/// documento —puntaje, etiquetas, descripción, fecha y lo ajeno—, de forma
/// transaccional ([`commit_sidecar_change`]).
///
/// **Concurrencia optimista.** `base` es la edición que el editor cargó (su
/// baseline, lo que cree que hay en disco). Bajo el candado por ruta, antes de
/// reemplazar, se compara `base` contra el `vsk:Develop` que el sidecar tiene
/// **ahora**; si difieren, otra escritura —otra instancia, o una lectura que falló
/// y después se recuperó— dejó ediciones que este editor no vio, y el guardado se
/// rechaza ([`EDITS_CONFLICT_MSG`]) en vez de pisarlas a ciegas. La comparación es
/// en forma canónica (ambos lados `normalize()`): un sidecar sin ediciones y lo
/// neutro cuentan como iguales. #111 cerró el camino de lectura (un error no se
/// toma como «sin ediciones»); esto cierra el de escritura.
///
/// Devuelve los parámetros **tal como quedaron guardados** (ya normalizados), para
/// que el front muestre y propague ese valor canónico y no el crudo que mandó.
///
/// Las ediciones no se guardan en la cache del índice: se leen del sidecar cuando
/// se las necesita (al abrir el visor o al exportar), así que la actualización de
/// cache es un no-op. El original del archivo nunca se toca.
#[tauri::command]
pub fn set_edits(
    path: String,
    settings: EditSettings,
    base: EditSettings,
) -> Result<EditSettings, String> {
    set_edits_impl(get_db(), path, settings, base)
}

/// El cuerpo de [`set_edits`] con la base recibida, para probarlo sin la base global
/// (mismo patrón que `set_description_impl`). La base entra porque la pertenencia del
/// sidecar se decide contra la fila (#112): `commit_sidecar_change` la necesita.
fn set_edits_impl(
    db: &Database,
    path: String,
    settings: EditSettings,
    base: EditSettings,
) -> Result<EditSettings, String> {
    let normalized = settings.normalize();
    let stored = if normalized.is_identity() {
        None
    } else {
        Some(normalized)
    };
    // La baseline del editor, en forma canónica, para compararla contra lo que el
    // sidecar tiene ahora (leído bajo el candado, dentro del `plan`).
    let base = canonical_baseline(base);

    commit_sidecar_change(
        db,
        Path::new(&path),
        move |previous| {
            // El `vsk:Develop` que el sidecar tiene AHORA, en la misma forma
            // canónica que `base`. Un sidecar ausente o sin ediciones es lo neutro.
            // (`previous` ya trae propagado cualquier error de lectura: un sidecar
            // ilegible no llega hasta acá, falla antes.)
            let current = canonical_baseline(
                xmp::parse_xmp(previous.unwrap_or(""))
                    .develop
                    .unwrap_or_default(),
            );
            if current != base {
                return Err(EDITS_CONFLICT_MSG.to_string());
            }
            Ok(Some((SidecarEdit::Develop(stored), ())))
        },
        |()| Ok(()),
    )?;

    Ok(normalized)
}

/// Sólo para pruebas: una base en memoria para los lectores que ahora la reciben
/// (`set_edits_impl`, `render_edited_preview_impl`). Sin fila sembrada, `owned_sidecar`
/// es `None` y la comparación cae al archivo —el comportamiento previo a #112—, que es
/// justo lo que esperan las pruebas que no simulan una edición in situ.
#[cfg(test)]
fn test_db() -> Database {
    Database::in_memory().unwrap()
}

/// Renderiza la vista previa de una imagen **con sus ediciones aplicadas** y la
/// devuelve como data URI JPEG, para mostrarla en el visor sin tocar el original.
/// El visor sólo lo llama cuando la foto tiene ediciones; una foto sin editar se
/// muestra directo desde su archivo. `max_edge`, si viene, limita el lado largo
/// (la vista no necesita toda la resolución del original).
///
/// Corre en un hilo aparte (`spawn_blocking`): decodificar y re-encodear una foto
/// grande no debe trabar la interfaz. El resultado se calcula con el mismo
/// `apply` puro que usa la exportación, así que lo que se ve y lo que se exporta
/// coinciden.
#[tauri::command]
pub async fn render_edited_preview(path: String, max_edge: Option<u32>) -> Result<String, String> {
    let db = get_db();
    tauri::async_runtime::spawn_blocking(move || {
        render_edited_preview_checked_impl(db, &path, max_edge)
    })
    .await
    .map_err(|e| format!("No se pudo renderizar la vista previa: {e}"))?
}

/// Verifica que la foto esté en el índice antes de decodificarla y devolver sus
/// píxeles. El comando llega del frontend y, como [`delete_to_trash`], no debe
/// poder leer cualquier archivo que el proceso pueda abrir: sólo fotos indexadas.
/// Separado del render puro para probar la verificación con una base en memoria.
fn render_edited_preview_checked_impl(
    db: &Database,
    path: &str,
    max_edge: Option<u32>,
) -> Result<String, String> {
    if db
        .get_by_path(path)
        .map_err(|e| format!("Database error: {e}"))?
        .is_none()
    {
        return Err(format!("La ruta no está en el índice: {path}"));
    }
    render_edited_preview_impl(db, path, max_edge)
}

/// El cuerpo de [`render_edited_preview`], sincrónico, para poder probarlo sin el
/// runtime de Tauri. La pertenencia del sidecar usa la misma política que el guardado y la
/// exportación (`read_sidecar_owned_for`, contra la identidad de la fila): así lo que se ve
/// y lo que se exporta siguen coincidiendo, incluso en la ventana entre una edición in situ
/// y el re-escaneo.
fn render_edited_preview_impl(
    db: &Database,
    path: &str,
    max_edge: Option<u32>,
) -> Result<String, String> {
    use base64::Engine;

    // Un error de lectura del sidecar se propaga (no se trata como «sin
    // ediciones»): mejor que falle la vista previa a mostrar el original como si
    // no tuviera ediciones.
    // Igual que `get_edits`: un sidecar que pertenece a otra foto (ruta reusada) se
    // ignora, así la vista previa muestra el original y no las ediciones ajenas.
    let settings = match read_sidecar_owned_for(db, Path::new(path))? {
        xmp::SidecarRead::Owned(meta) => meta.develop.unwrap_or_default(),
        xmp::SidecarRead::Absent | xmp::SidecarRead::Foreign(_) => EditSettings::default(),
    };
    let decoded = crate::indexer::thumbnail::decode_image_oriented(Path::new(path))?;
    let mut edited = settings.apply(&decoded);

    if let Some(max) = max_edge {
        if max > 0 && (edited.width() > max || edited.height() > max) {
            edited = edited.resize(max, max, image::imageops::FilterType::Lanczos3);
        }
    }

    let mut buf: Vec<u8> = Vec::new();
    edited
        .write_to(
            &mut std::io::Cursor::new(&mut buf),
            image::ImageFormat::Jpeg,
        )
        .map_err(|e| format!("No se pudo encodear la vista previa: {e}"))?;
    let encoded = base64::engine::general_purpose::STANDARD.encode(&buf);
    Ok(format!("data:image/jpeg;base64,{encoded}"))
}

/// El árbol de etiquetas de toda la biblioteca, para el gestor. Cada nodo trae su
/// ruta completa, su hoja y cuántas imágenes tienen esa etiqueta exacta; los
/// nodos intermedios aparecen aunque nadie los tenga como etiqueta (`"viaje"`
/// existe si hay `"viaje|japón"`).
#[tauri::command]
pub fn list_tags() -> Result<Vec<TagNode>, String> {
    list_tags_impl(get_db())
}

fn list_tags_impl(db: &Database) -> Result<Vec<TagNode>, String> {
    let counts = db
        .tag_counts()
        .map_err(|e| format!("Database error: {e}"))?;
    Ok(tag_tree::build_tag_tree(&counts))
}

/// Renombra una etiqueta —o la fusiona con otra que ya exista— en toda la
/// biblioteca: mueve el nodo `from` a `to` arrastrando su descendencia
/// (`"viaje"`→`"vacaciones"` también mueve `"viaje|japón"`). Si `to` ya existe,
/// las dos ramas quedan fundidas. Devuelve cuántas imágenes cambiaron.
#[tauri::command]
pub fn rename_tag(from: String, to: String) -> Result<usize, String> {
    let from = tag_tree::normalize_tag_path(&from)
        .ok_or_else(|| "La etiqueta de origen está vacía".to_string())?;
    let to = tag_tree::normalize_tag_path(&to)
        .ok_or_else(|| "La etiqueta de destino está vacía".to_string())?;
    // Renombrar una etiqueta dentro de su propia descendencia (`"a"`→`"a|b"`) no
    // es una fusión: movería el destino en vez de preservarlo y, al reintentar
    // tras un fallo, le iría sumando tramos. Se rechaza. Mover una rama hacia
    // arriba (`"a|b"`→`"a"`) o hacia otra rama disjunta sigue valiendo.
    if from != to && tag_tree::is_descendant_or_self(&to, &from) {
        return Err(
            "No se puede renombrar una etiqueta dentro de su propia descendencia".to_string(),
        );
    }
    rewrite_library(get_db(), |tags| tag_tree::apply_rename(tags, &from, &to))
}

/// Borra una etiqueta y toda su descendencia en toda la biblioteca (`"viaje"` se
/// lleva `"viaje|japón|tokio"`, pero deja `"viajes"`). Devuelve cuántas imágenes
/// cambiaron.
#[tauri::command]
pub fn delete_tag(tag: String) -> Result<usize, String> {
    let tag =
        tag_tree::normalize_tag_path(&tag).ok_or_else(|| "La etiqueta está vacía".to_string())?;
    rewrite_library(get_db(), |tags| tag_tree::apply_delete(tags, &tag))
}

/// Recorre toda la biblioteca aplicando `rewrite` a las etiquetas de cada imagen
/// y, donde el resultado cambia, reescribe el sidecar XMP y la cache de forma
/// transaccional ([`commit_sidecar_change`]). Devuelve cuántas imágenes cambiaron.
///
/// Las etiquetas que transforma son las que el **sidecar tiene ahora**, leídas
/// bajo el candado por ruta: el sidecar es la fuente de verdad y otra aplicación
/// pudo haberlo cambiado desde el último escaneo, así que partir de la cache
/// perdería esas etiquetas ajenas. La cache sólo entra como respaldo cuando no
/// hay sidecar legible. El «no cambió nada» se decide contra la forma canónica de
/// esas etiquetas, para no reescribir una imagen sólo por normalizar su grafía.
///
/// No es atómico entre imágenes: cada sidecar se mueve por su cuenta —lo
/// inherente a tener la verdad en un sidecar por foto— y un fallo a mitad de
/// camino deja hecho lo ya hecho. Ante el primer fallo de escritura corta y lo
/// reporta.
fn rewrite_library(
    db: &Database,
    rewrite: impl Fn(&[String]) -> Vec<String>,
) -> Result<usize, String> {
    let items = db
        .search(&MediaFilter::default())
        .map_err(|e| format!("Database error: {e}"))?;

    let mut changed = 0usize;
    for item in items {
        let path = item.original_path.clone();
        let cache_tags = item.tags.clone();
        let committed = commit_sidecar_change(
            db,
            Path::new(&path),
            |previous| {
                // La verdad es el sidecar; la cache sólo cubre el caso sin sidecar.
                let current = match previous {
                    Some(xml) => xmp::parse_xmp(xml).tags,
                    None => cache_tags.clone(),
                };
                let baseline = tag_tree::normalize_tag_list(current.clone());
                let next = rewrite(&current);
                if next == baseline {
                    Ok(None)
                } else {
                    Ok(Some((SidecarEdit::Tags(next.clone()), next)))
                }
            },
            |next| {
                db.set_tags(&path, next)
                    .map_err(|e| format!("Database error: {e}"))
            },
        )?;
        if committed {
            changed += 1;
        }
    }
    Ok(changed)
}

// ─── Álbumes ─────────────────────────────────────────────────────────────────
// Colecciones manuales de fotos y videos. Cada comando es una cáscara fina sobre
// su `_impl(&Database, …)`, el costón de prueba: así la lógica —normalizar el
// nombre, rechazar lo vacío, traducir «no encontrado»— se ejerce sobre una base
// en memoria sin pasar por el estado global `DB`.

/// Crea un álbum vacío con ese nombre (normalizado: recortado y con los espacios
/// internos colapsados). Devuelve el álbum ya con su `id` y conteo en cero.
#[tauri::command]
pub fn create_album(name: String) -> Result<Album, String> {
    create_album_impl(get_db(), &name)
}

fn create_album_impl(db: &Database, name: &str) -> Result<Album, String> {
    let name = albums::normalize_album_name(name)
        .ok_or_else(|| "El nombre del álbum está vacío".to_string())?;
    let id = db
        .create_album(&name)
        .map_err(|e| format!("Database error: {e}"))?;
    Ok(Album {
        id,
        name,
        item_count: 0,
    })
}

/// Renombra un álbum. Rechaza el nombre vacío y el `id` inexistente con un error
/// claro, en vez de decir que renombró sin haber tocado nada.
#[tauri::command]
pub fn rename_album(id: i64, name: String) -> Result<(), String> {
    rename_album_impl(get_db(), id, &name)
}

fn rename_album_impl(db: &Database, id: i64, name: &str) -> Result<(), String> {
    let name = albums::normalize_album_name(name)
        .ok_or_else(|| "El nombre del álbum está vacío".to_string())?;
    let changed = db
        .rename_album(id, &name)
        .map_err(|e| format!("Database error: {e}"))?;
    if changed == 0 {
        return Err(format!("No se encontró el álbum {id}"));
    }
    Ok(())
}

/// Borra un álbum (y sus membresías; las fotos quedan). Borrar uno que ya no
/// está no es un error: la vista queda igual de limpia.
#[tauri::command]
pub fn delete_album(id: i64) -> Result<(), String> {
    delete_album_impl(get_db(), id)
}

fn delete_album_impl(db: &Database, id: i64) -> Result<(), String> {
    db.delete_album(id)
        .map(|_| ())
        .map_err(|e| format!("Database error: {e}"))
}

/// Todos los álbumes con su conteo, para la lista de la barra lateral.
#[tauri::command]
pub fn list_albums() -> Result<Vec<Album>, String> {
    list_albums_impl(get_db())
}

fn list_albums_impl(db: &Database) -> Result<Vec<Album>, String> {
    db.list_albums().map_err(|e| format!("Database error: {e}"))
}

/// Agrega los ítems seleccionados a un álbum (idempotente: no duplica los que ya
/// estaban). Devuelve cuántos miembros nuevos entraron. Rechaza un álbum que no
/// existe, para no tragarse en silencio una selección que no fue a ningún lado.
#[tauri::command]
pub fn add_to_album(album_id: i64, media_ids: Vec<i64>) -> Result<usize, String> {
    add_to_album_impl(get_db(), album_id, &media_ids)
}

fn add_to_album_impl(db: &Database, album_id: i64, media_ids: &[i64]) -> Result<usize, String> {
    if !db
        .album_exists(album_id)
        .map_err(|e| format!("Database error: {e}"))?
    {
        return Err(format!("No se encontró el álbum {album_id}"));
    }
    db.add_items_to_album(album_id, media_ids)
        .map_err(|e| format!("Database error: {e}"))
}

/// Quita ítems de un álbum (sólo la membresía). Devuelve cuántos se quitaron.
#[tauri::command]
pub fn remove_from_album(album_id: i64, media_ids: Vec<i64>) -> Result<usize, String> {
    remove_from_album_impl(get_db(), album_id, &media_ids)
}

fn remove_from_album_impl(
    db: &Database,
    album_id: i64,
    media_ids: &[i64],
) -> Result<usize, String> {
    db.remove_items_from_album(album_id, media_ids)
        .map_err(|e| format!("Database error: {e}"))
}

/// Los ítems de un álbum, en el orden en que se agregaron, para pintar la vista
/// del álbum.
#[tauri::command]
pub fn album_items(album_id: i64) -> Result<Vec<MediaItem>, String> {
    album_items_impl(get_db(), album_id)
}

fn album_items_impl(db: &Database, album_id: i64) -> Result<Vec<MediaItem>, String> {
    db.album_items(album_id)
        .map_err(|e| format!("Database error: {e}"))
}

/// La fecha de captura a fijar, que puede venir incompleta: sólo el año (copias
/// escaneadas sin fecha completa) o el año y el mes. La hora es opcional y por
/// omisión es medianoche.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CaptureDateInput {
    pub year: i32,
    pub month: Option<u32>,
    pub day: Option<u32>,
    #[serde(default)]
    pub hour: u32,
    #[serde(default)]
    pub minute: u32,
    #[serde(default)]
    pub second: u32,
}

/// El desplazamiento con signo que se le aplica a un lote de fechas (el reloj de
/// la cámara estaba corrido una constante). Cada componente puede ser negativo.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CaptureOffset {
    #[serde(default)]
    pub days: i64,
    #[serde(default)]
    pub hours: i64,
    #[serde(default)]
    pub minutes: i64,
    #[serde(default)]
    pub seconds: i64,
}

/// Lo que devuelve un desplazamiento en lote: cuántas fotos se movieron y, si se
/// pidió reflejar en XMP, los errores de los sidecars que no se pudieron escribir
/// (el índice —la fuente de verdad— ya se actualizó igual).
#[derive(Debug, Clone, Serialize)]
pub struct ShiftReport {
    pub updated: usize,
    pub xmp_errors: Vec<String>,
}

/// Fija la fecha de captura de una imagen. Canoniza la fecha —que puede venir
/// incompleta: sólo año, o año y mes— a `YYYY-MM-DD HH:MM:SS` más su precisión, la
/// escribe en el índice dejándola **fijada** (el escaneo ya no la vuelve a derivar
/// del EXIF) y, si `write_xmp`, la refleja además en el sidecar XMP de forma
/// transaccional ([`commit_sidecar_edit`]: el sidecar y la cache se mueven juntos).
#[tauri::command]
pub fn set_capture_date(
    path: String,
    date: CaptureDateInput,
    write_xmp: bool,
) -> Result<(), String> {
    let (created_at, precision) = capture_date::canonical(
        date.year,
        date.month,
        date.day,
        date.hour,
        date.minute,
        date.second,
    )
    .ok_or_else(|| "La fecha indicada no es válida".to_string())?;

    let db = get_db();
    let write_cache = || {
        let rows = db
            .set_capture_date(&path, &created_at, precision.as_str())
            .map_err(|e| format!("Database error: {e}"))?;
        // Un UPDATE que no tocó ninguna fila es una ruta que no está indexada: se
        // informa como error en vez de confirmar una corrección que no se guardó.
        // En el camino con XMP esto además revierte el sidecar ya escrito.
        if rows == 0 {
            return Err("La imagen no está en el índice".to_string());
        }
        Ok(())
    };

    if !write_xmp {
        return write_cache();
    }

    let xmp_date = capture_date::xmp_datetime(&created_at, precision)
        .ok_or_else(|| "No se pudo formatear la fecha para el XMP".to_string())?;
    commit_sidecar_edit(
        db,
        Path::new(&path),
        SidecarEdit::CaptureDate(Some(xmp_date)),
        write_cache,
    )
}

/// Desplaza la fecha de captura de varias imágenes por un offset con signo. Aplica
/// el desplazamiento en el índice en una sola transacción (la fuente de verdad), y
/// si `write_xmp` refleja cada fecha nueva en su sidecar XMP **best-effort**: un
/// sidecar que falle NO revierte el desplazamiento ya guardado; se juntan los
/// errores y se informan. Devuelve cuántas fotos se movieron y esos errores.
#[tauri::command]
pub async fn shift_capture_dates(
    paths: Vec<String>,
    offset: CaptureOffset,
    write_xmp: bool,
) -> Result<ShiftReport, String> {
    let seconds =
        capture_date::offset_seconds(offset.days, offset.hours, offset.minutes, offset.seconds);
    if seconds == 0 {
        return Err("El desplazamiento es cero: no hay nada que cambiar".to_string());
    }

    // Un comando síncrono corre en el hilo principal de Tauri; el lote recorre
    // todas las rutas y, con XMP, lee y reescribe cada sidecar, así que podría
    // clavar la interfaz. Como `find_duplicate_groups`, se corre en un hilo aparte.
    tauri::async_runtime::spawn_blocking(move || {
        shift_capture_dates_impl(get_db(), &paths, seconds, write_xmp)
    })
    .await
    .map_err(|e| format!("Error en el hilo de desplazamiento: {e}"))?
}

/// La lógica de `shift_capture_dates`, con la base como parámetro para poder
/// probarla sobre una base en memoria sin el singleton global.
pub fn shift_capture_dates_impl(
    db: &Database,
    paths: &[String],
    seconds: i64,
    write_xmp: bool,
) -> Result<ShiftReport, String> {
    let updated = db
        .shift_capture_dates(paths, seconds)
        .map_err(|e| format!("Database error: {e}"))?;

    let mut xmp_errors = Vec::new();
    if write_xmp {
        for (path, _created_at, _precision) in &updated {
            if let Err(e) = export_capture_date_to_sidecar(db, Path::new(path)) {
                xmp_errors.push(format!("{path}: {e}"));
            }
        }
    }

    Ok(ShiftReport {
        updated: updated.len(),
        xmp_errors,
    })
}

/// Exporta al sidecar XMP la fecha que el índice tiene ahora para la imagen,
/// preservando el resto del documento, bajo el candado por ruta (como el escaneo).
/// Best-effort: no toca la cache —el índice ya es la fuente de verdad del
/// desplazamiento en lote—, sólo exporta la fecha para otras aplicaciones.
/// Re-lee el `created_at` del DB **dentro** del candado por ruta, no el valor que
/// calculó la transacción del lote: así, si una edición individual cambió la fecha
/// entre la transacción y esta exportación, el sidecar queda con la fecha vigente
/// y no se pisa con una más vieja. Si la ruta ya no está indexada, no hace nada.
fn export_capture_date_to_sidecar(db: &Database, image_path: &Path) -> Result<(), String> {
    // Pasa por `commit_sidecar_change` —en vez de leer/escribir a mano— para heredar
    // su candado por ruta, el estampado de la identidad del archivo y el descarte de
    // un sidecar ajeno: así exportar la fecha a una foto nueva que ocupó una ruta
    // vieja no arrastra el árbol del sidecar anterior.
    commit_sidecar_change(
        db,
        image_path,
        |_previous| {
            let path = image_path.to_string_lossy();
            let Some((created_at, precision)) = db
                .capture_date_of(&path)
                .map_err(|e| format!("Database error: {e}"))?
            else {
                return Ok(None);
            };
            let precision =
                capture_date::Precision::from_column(precision.as_deref().unwrap_or("full"));
            let Some(xmp_date) = capture_date::xmp_datetime(&created_at, precision) else {
                return Ok(None);
            };
            Ok(Some((SidecarEdit::CaptureDate(Some(xmp_date)), ())))
        },
        |()| Ok(()),
    )
    .map(|_changed| ())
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

/// Una ruta que no se pudo mandar a la papelera, con el motivo, para informar
/// el lote sin cortar en el primer fallo.
#[derive(Debug, Serialize, Clone, PartialEq, Eq)]
pub struct TrashFailure {
    pub path: String,
    pub error: String,
}

/// El resultado de mandar varias fotos a la papelera de una vez: cuántas
/// entraron y cuáles fallaron (con su motivo).
#[derive(Debug, Serialize, Clone, Default, PartialEq, Eq)]
pub struct TrashReport {
    pub trashed: usize,
    pub failed: Vec<TrashFailure>,
}

/// Manda varias fotos a la papelera de una sola acción —lo que usa el culling
/// para vaciar todas las rechazadas—. Es best-effort: ante un fallo en una ruta
/// no corta, sigue con las demás y lo acumula en `failed`, para que una foto que
/// ya no está o que perdió el permiso no deje al resto sin borrar. Cada ruta
/// pasa por el mismo `delete_to_trash_impl` que el borrado de a una (sólo rutas
/// indexadas, distingue «ya no está» de «no se pudo averiguar»).
#[tauri::command]
pub fn delete_many_to_trash(paths: Vec<String>) -> Result<TrashReport, String> {
    Ok(delete_many_to_trash_impl(get_db(), &paths))
}

/// La lógica de [`delete_many_to_trash`], con la base como parámetro, para
/// probarla sobre una base en memoria y archivos temporales.
pub fn delete_many_to_trash_impl(db: &Database, paths: &[String]) -> TrashReport {
    let mut report = TrashReport::default();
    for path in paths {
        match delete_to_trash_impl(db, path) {
            Ok(()) => report.trashed += 1,
            Err(error) => report.failed.push(TrashFailure {
                path: path.clone(),
                error,
            }),
        }
    }
    report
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

/// Los metadatos para mostrar de una foto —cámara, exposición, fecha,
/// dimensiones, tamaño y GPS— que el panel de información del visor pide a
/// demanda cuando se despliega. Lee el archivo, no el índice: es información
/// para mirar, no para filtrar. Una foto sin EXIF, o que no se puede abrir,
/// devuelve lo que haya (al menos el tamaño) en vez de un error.
///
/// Va por `spawn_blocking` —como `find_duplicate_groups`— porque leer el EXIF
/// abre y recorre el archivo, y en un RAW basado en TIFF `kamadak-exif` lo lee
/// hasta el final: en un disco lento eso clavaría la interfaz si corriera en el
/// hilo principal.
#[tauri::command]
pub async fn photo_metadata(path: String) -> Result<PhotoMetadata, String> {
    tauri::async_runtime::spawn_blocking(move || read_photo_metadata(Path::new(&path)))
        .await
        .map_err(|e| format!("Error en el hilo de metadatos: {e}"))
}

#[tauri::command]
pub fn clear_cache() -> Result<String, String> {
    let db = get_db();

    // «Limpiar caché» ya NO es un reset total: conserva las filas con fecha
    // corregida (date_precision no nulo) y sus miniaturas, y borra el resto. El
    // reescaneo reconstruye lo borrado y el upsert `ON CONFLICT` no vuelve a pisar
    // la fecha de las fijadas, así que una corrección sobrevive a Limpiar caché +
    // reescaneo, con o sin exportación a XMP. Antes borraba todo y las correcciones
    // se perdían (a diferencia del puntaje y las etiquetas, que el escaneo re-lee
    // del sidecar).
    let kept_paths = db
        .clear_unpinned()
        .map_err(|e| format!("Database error: {}", e))?;

    if let Ok(thumbnails_dir) = crate::indexer::thumbnail::get_thumbnails_dir() {
        if thumbnails_dir.exists() {
            let keep: std::collections::HashSet<std::ffi::OsString> = kept_paths
                .iter()
                .filter_map(|p| {
                    crate::indexer::thumbnail::thumbnail_path_for(Path::new(p), &thumbnails_dir)
                        .file_name()
                        .map(|name| name.to_os_string())
                })
                .collect();
            let entries = std::fs::read_dir(&thumbnails_dir)
                .map_err(|e| format!("Error reading thumbnails directory: {}", e))?;
            for entry in entries {
                let entry =
                    entry.map_err(|e| format!("Error reading thumbnails directory: {}", e))?;
                if !keep.contains(&entry.file_name()) {
                    // Best-effort: una miniatura que no se puede borrar no corta la
                    // limpieza; el reescaneo la regenera igual.
                    let _ = std::fs::remove_file(entry.path());
                }
            }
        }
    }

    Ok("Cache cleared successfully".to_string())
}

/// Exporta la selección (galería web, collage u hoja de contacto). Corre en un
/// hilo aparte: compone imágenes y escribe archivos, que es trabajo de disco y
/// CPU que no debe trabar el hilo de la interfaz. La lógica vive en
/// [`crate::export`]; acá sólo se le pasa la base y la petición.
#[tauri::command]
pub async fn export_selection(
    request: crate::export::ExportRequest,
) -> Result<crate::export::ExportReport, String> {
    let db = get_db();
    tauri::async_runtime::spawn_blocking(move || crate::export::run_export(db, &request))
        .await
        .map_err(|e| format!("Error en el hilo de exportación: {e}"))?
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::OsString;
    use std::path::PathBuf;
    use std::sync::{Mutex, MutexGuard};

    /// `XDG_DATA_HOME` es una variable global del proceso y los tests corren en
    /// paralelo: dos que la apunten a carpetas distintas se pisarían la papelera.
    /// Quien la toca toma este cerrojo (vía [`EntornoDePapelera`]) hasta terminar.
    static CERROJO_ENTORNO_PAPELERA: Mutex<()> = Mutex::new(());

    /// Apunta la papelera freedesktop a `carpeta` mientras viva y, al soltarse
    /// —también si el test entra en pánico—, restaura el valor previo y suelta el
    /// cerrojo.
    struct EntornoDePapelera {
        previo: Option<OsString>,
        _cerrojo: MutexGuard<'static, ()>,
    }

    impl EntornoDePapelera {
        fn fijar(carpeta: PathBuf) -> Self {
            // Un test que entró en pánico envenena el cerrojo; el siguiente igual
            // tiene que poder correr.
            let cerrojo = CERROJO_ENTORNO_PAPELERA
                .lock()
                .unwrap_or_else(|envenenado| envenenado.into_inner());
            let previo = std::env::var_os("XDG_DATA_HOME");
            std::env::set_var("XDG_DATA_HOME", carpeta);
            Self {
                previo,
                _cerrojo: cerrojo,
            }
        }
    }

    impl Drop for EntornoDePapelera {
        fn drop(&mut self) {
            match self.previo.take() {
                Some(valor) => std::env::set_var("XDG_DATA_HOME", valor),
                None => std::env::remove_var("XDG_DATA_HOME"),
            }
        }
    }

    /// Lo que `get_edits` devuelve, pero con la base recibida (el comando usa la base
    /// global del usuario, que una prueba no debe tocar).
    fn get_edits_con(db: &Database, ruta: &str) -> Result<EditSettings, String> {
        let develop = match read_sidecar_owned_for(db, Path::new(ruta))? {
            xmp::SidecarRead::Owned(meta) => meta.develop.unwrap_or_default(),
            xmp::SidecarRead::Absent | xmp::SidecarRead::Foreign(_) => EditSettings::default(),
        };
        Ok(develop.normalize())
    }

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
            date_precision: None,
            description: None,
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
        let _entorno = EntornoDePapelera::fijar(base.join("data"));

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
    fn el_lote_manda_todas_a_la_papelera_y_las_saca_del_indice() {
        let base: PathBuf =
            std::env::temp_dir().join(format!("vasak-gallery-lote-ok-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&base).unwrap();
        let _entorno = EntornoDePapelera::fijar(base.join("data"));
        let db = Database::in_memory().unwrap();
        let mut rutas = Vec::new();
        for nombre in ["a.jpg", "b.jpg"] {
            let archivo = base.join(nombre);
            std::fs::write(&archivo, b"x").unwrap();
            let ruta = archivo.to_string_lossy().to_string();
            sembrar(&db, &ruta, "2024-01-01 10:00:00", 0);
            rutas.push(ruta);
        }
        sembrar(&db, "/queda.jpg", "2024-01-02 10:00:00", 0);

        let reporte = delete_many_to_trash_impl(&db, &rutas);

        let archivos_siguen = rutas.iter().any(|r| Path::new(r).exists());
        let filas_siguen = rutas.iter().any(|r| db.get_by_path(r).unwrap().is_some());
        let otra_sigue = db.get_by_path("/queda.jpg").unwrap().is_some();
        let _ = std::fs::remove_dir_all(&base);
        assert_eq!(reporte.trashed, 2);
        assert!(reporte.failed.is_empty());
        assert!(!archivos_siguen, "algún archivo sigue en su ruta");
        assert!(!filas_siguen, "alguna fila sigue en el índice");
        assert!(otra_sigue, "se llevó una foto que no estaba en el lote");
    }

    #[test]
    fn en_el_lote_una_ruta_no_indexada_va_a_los_fallos_y_no_se_toca() {
        let base =
            std::env::temp_dir().join(format!("vasak-gallery-lote-no-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&base).unwrap();
        let ajeno = base.join("ajeno.txt");
        std::fs::write(&ajeno, b"no es de la galeria").unwrap();
        let ruta = ajeno.to_string_lossy().to_string();
        let db = Database::in_memory().unwrap();

        let reporte = delete_many_to_trash_impl(&db, std::slice::from_ref(&ruta));

        let sigue = ajeno.exists();
        let _ = std::fs::remove_dir_all(&base);
        assert_eq!(reporte.trashed, 0);
        assert_eq!(reporte.failed.len(), 1);
        assert_eq!(reporte.failed[0].path, ruta);
        assert!(!reporte.failed[0].error.is_empty());
        assert!(sigue, "borró un archivo que no está en el índice");
    }

    #[test]
    fn el_lote_parcial_no_corta_en_el_primer_fallo() {
        let db = Database::in_memory().unwrap();
        // Dos fantasmas indexados (se limpian del índice) con una ruta no indexada
        // en el medio: si el lote cortara en el fallo, la tercera quedaría.
        let (a, b) = ("/no/existe/lote-a.jpg", "/no/existe/lote-b.jpg");
        sembrar(&db, a, "2024-01-01 10:00:00", 0);
        sembrar(&db, b, "2024-01-02 10:00:00", 0);
        let rutas = vec![a.to_string(), "/no/indexada.jpg".to_string(), b.to_string()];

        let reporte = delete_many_to_trash_impl(&db, &rutas);

        assert_eq!(reporte.trashed, 2);
        assert_eq!(
            reporte
                .failed
                .iter()
                .map(|f| f.path.as_str())
                .collect::<Vec<_>>(),
            vec!["/no/indexada.jpg"]
        );
        assert!(db.get_by_path(a).unwrap().is_none());
        assert!(
            db.get_by_path(b).unwrap().is_none(),
            "no siguió tras el fallo"
        );
    }

    #[test]
    fn el_lote_vacio_devuelve_el_reporte_en_cero() {
        let db = Database::in_memory().unwrap();
        sembrar(&db, "/a.jpg", "2024-01-01 10:00:00", 0);

        let reporte = delete_many_to_trash_impl(&db, &[]);

        assert_eq!(reporte, TrashReport::default());
        assert_eq!(reporte.trashed, 0);
        assert!(reporte.failed.is_empty());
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

    // ── commit_sidecar_edit: sidecar y cache se mueven juntos o no se mueven ──

    /// Directorio temporal único que se borra al salir del alcance.
    struct DirTemporal(PathBuf);

    impl DirTemporal {
        fn nuevo(nombre: &str) -> Self {
            let nanos = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos();
            let dir = std::env::temp_dir().join(format!(
                "vasak-gallery-commit-{nombre}-{}-{nanos}",
                std::process::id()
            ));
            std::fs::create_dir_all(&dir).unwrap();
            DirTemporal(dir)
        }

        fn imagen(&self) -> PathBuf {
            self.0.join("foto.jpg")
        }
    }

    impl Drop for DirTemporal {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    const PREVIO: &str = r#"<rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#"><rdf:Description xmlns:xmp="http://ns.adobe.com/xap/1.0/" xmp:Rating="2"/></rdf:RDF>"#;

    #[test]
    fn si_la_cache_falla_el_sidecar_vuelve_a_su_contenido_previo() {
        let dir = DirTemporal::nuevo("revierte");
        let img = dir.imagen();
        std::fs::write(xmp::sidecar_path(&img), PREVIO).unwrap();

        let r = commit_sidecar_edit(&test_db(), &img, SidecarEdit::Rating(Some(5)), || {
            Err("boom".into())
        });

        assert_eq!(r, Err("boom".to_string()));
        let en_disco = std::fs::read_to_string(xmp::sidecar_path(&img)).unwrap();
        assert_eq!(en_disco, PREVIO, "el sidecar debe quedar byte a byte igual");
    }

    #[test]
    fn si_la_cache_falla_y_no_habia_sidecar_no_queda_ninguno() {
        let dir = DirTemporal::nuevo("borra");
        let img = dir.imagen();

        let r = commit_sidecar_edit(
            &test_db(),
            &img,
            SidecarEdit::Tags(vec!["Mar".into()]),
            || Err("boom".into()),
        );

        assert_eq!(r, Err("boom".to_string()));
        assert!(
            !xmp::sidecar_path(&img).exists(),
            "el sidecar creado por la edición debe borrarse"
        );
    }

    #[test]
    fn si_la_cache_responde_bien_queda_el_valor_nuevo_en_el_sidecar() {
        let dir = DirTemporal::nuevo("confirma");
        let img = dir.imagen();
        std::fs::write(xmp::sidecar_path(&img), PREVIO).unwrap();

        let mut llamado = false;
        let r = commit_sidecar_edit(&test_db(), &img, SidecarEdit::Rating(Some(5)), || {
            llamado = true;
            Ok(())
        });

        assert_eq!(r, Ok(()));
        assert!(llamado, "la cache se actualiza después de escribir");
        assert_eq!(xmp::read_sidecar(&img).unwrap().rating, Some(5));
    }

    #[test]
    fn sin_sidecar_previo_y_con_cache_ok_se_crea_el_sidecar() {
        let dir = DirTemporal::nuevo("crea");
        let img = dir.imagen();

        commit_sidecar_edit(
            &test_db(),
            &img,
            SidecarEdit::Tags(vec!["Mar".into()]),
            || Ok(()),
        )
        .unwrap();

        assert_eq!(
            xmp::read_sidecar(&img).unwrap().tags,
            vec!["Mar".to_string()]
        );
    }

    #[test]
    fn la_cache_se_actualiza_con_el_sidecar_ya_escrito() {
        let dir = DirTemporal::nuevo("orden");
        let img = dir.imagen();
        let img_cierre = img.clone();

        let mut visto = None;
        commit_sidecar_edit(&test_db(), &img, SidecarEdit::Rating(Some(4)), || {
            visto = xmp::read_sidecar(&img_cierre).map(|m| m.rating);
            Ok(())
        })
        .unwrap();

        assert_eq!(
            visto,
            Some(Some(4)),
            "el sidecar se escribe antes que la cache"
        );
    }

    #[test]
    fn editar_por_el_commit_conserva_lo_ajeno_del_sidecar() {
        let dir = DirTemporal::nuevo("preserva");
        let img = dir.imagen();
        let con_ajeno = PREVIO.replace(
            "xmp:Rating=\"2\"/>",
            "xmp:Rating=\"2\" xmlns:o=\"urn:other\"><o:Dato>cara</o:Dato></rdf:Description>",
        );
        std::fs::write(xmp::sidecar_path(&img), &con_ajeno).unwrap();

        commit_sidecar_edit(
            &test_db(),
            &img,
            SidecarEdit::Tags(vec!["Mar".into()]),
            || Ok(()),
        )
        .unwrap();

        let en_disco = std::fs::read_to_string(xmp::sidecar_path(&img)).unwrap();
        assert!(en_disco.contains("<o:Dato>cara</o:Dato>"), "{en_disco}");
        let m = xmp::read_sidecar(&img).unwrap();
        assert_eq!((m.rating, m.tags), (Some(2), vec!["Mar".to_string()]));
    }

    #[test]
    fn un_sidecar_ilegible_no_se_pisa_y_no_se_llama_a_la_cache() {
        let dir = DirTemporal::nuevo("ilegible");
        let img = dir.imagen();
        // Un directorio en lugar del archivo: la lectura falla con algo que no es NotFound.
        std::fs::create_dir(xmp::sidecar_path(&img)).unwrap();

        let mut llamado = false;
        let r = commit_sidecar_edit(&test_db(), &img, SidecarEdit::Rating(Some(1)), || {
            llamado = true;
            Ok(())
        });

        assert!(r.unwrap_err().contains("No se pudo leer el sidecar"));
        assert!(!llamado);
    }

    #[test]
    fn si_no_se_puede_escribir_el_sidecar_se_propaga_el_error_sin_tocar_la_cache() {
        let dir = DirTemporal::nuevo("sin-dir");
        let img = dir.0.join("no-existe").join("foto.jpg");

        let mut llamado = false;
        let r = commit_sidecar_edit(&test_db(), &img, SidecarEdit::Rating(Some(1)), || {
            llamado = true;
            Ok(())
        });

        assert!(r.unwrap_err().contains("No se pudo escribir el sidecar"));
        assert!(!llamado);
    }

    #[test]
    fn con_la_reversion_ok_se_devuelve_el_error_de_la_cache_tal_cual() {
        let dir = DirTemporal::nuevo("sin-prefijo");
        let img = dir.imagen();
        std::fs::write(xmp::sidecar_path(&img), PREVIO).unwrap();

        let r = commit_sidecar_edit(&test_db(), &img, SidecarEdit::Rating(Some(5)), || {
            Err("boom".into())
        });

        assert_eq!(r, Err("boom".to_string()));
    }

    #[test]
    fn si_falla_la_cache_y_tambien_la_reversion_se_reportan_los_dos_errores() {
        let dir = DirTemporal::nuevo("doble-fallo");
        let img = dir.imagen();
        let sidecar = xmp::sidecar_path(&img);
        std::fs::write(&sidecar, PREVIO).unwrap();

        // El cierre deja un directorio donde estaba el sidecar: el `rename` de
        // la reversión sobre un directorio falla de forma determinista.
        let r = commit_sidecar_edit(&test_db(), &img, SidecarEdit::Rating(Some(5)), || {
            std::fs::remove_file(&sidecar).unwrap();
            std::fs::create_dir(&sidecar).unwrap();
            Err("boom".into())
        });

        let e = r.unwrap_err();
        assert!(e.starts_with("boom"), "{e}");
        assert!(e.contains("además no se pudo revertir el sidecar"), "{e}");
    }

    #[test]
    fn si_falla_la_cache_y_no_se_puede_borrar_el_sidecar_creado_se_reportan_los_dos() {
        let dir = DirTemporal::nuevo("doble-fallo-borrado");
        let img = dir.imagen();
        let sidecar = xmp::sidecar_path(&img);

        // Sin sidecar previo: el cierre cambia el archivo recién creado por un
        // directorio, y `remove_file` sobre un directorio falla (no es NotFound).
        let r = commit_sidecar_edit(&test_db(), &img, SidecarEdit::Rating(Some(5)), || {
            std::fs::remove_file(&sidecar).unwrap();
            std::fs::create_dir(&sidecar).unwrap();
            Err("boom".into())
        });

        let e = r.unwrap_err();
        assert!(e.contains("además no se pudo revertir el sidecar"), "{e}");
    }

    #[test]
    fn si_la_cache_falla_y_el_sidecar_ya_no_esta_no_cuenta_como_fallo_de_reversion() {
        let dir = DirTemporal::nuevo("ya-borrado");
        let img = dir.imagen();
        let sidecar = xmp::sidecar_path(&img);

        let r = commit_sidecar_edit(&test_db(), &img, SidecarEdit::Rating(Some(5)), || {
            std::fs::remove_file(&sidecar).unwrap();
            Err("boom".into())
        });

        assert_eq!(r, Err("boom".to_string()));
    }

    // ── carrera escaneo ↔ guardado (#74) ──

    /// Reproduce la carrera: la edición escribe el sidecar nuevo (5 estrellas) y la
    /// cache falla; mientras el cierre `cache_update` está corriendo —el sidecar ya
    /// tiene el valor sin confirmar— un escaneo de fondo (en otro hilo) intenta
    /// refrescar la foto desde el sidecar. Devuelve el puntaje que quedó en la
    /// cache al terminar todo. Con el candado por ruta el escaneo espera a la
    /// reversión; sin él, lee el 5 transitorio y lo deja pegado en la cache.
    fn puntaje_en_cache_tras_un_escaneo_durante_un_guardado_fallido(
        nombre: &str,
        sidecar_previo: Option<&str>,
        cache_inicial: Option<u8>,
    ) -> Option<u8> {
        let dir = DirTemporal::nuevo(nombre);
        let img = dir.imagen();
        if let Some(xml) = sidecar_previo {
            std::fs::write(xmp::sidecar_path(&img), xml).unwrap();
        }
        let ruta = img.to_str().unwrap().to_string();
        let db = Database::in_memory().unwrap();
        db.insert_or_update_media(&item(&ruta, "2024-01-01 10:00:00"))
            .unwrap();
        db.set_rating(&ruta, cache_inicial).unwrap();

        let r = std::thread::scope(|s| {
            let mut escaneo = None;
            let r = commit_sidecar_edit(&test_db(), &img, SidecarEdit::Rating(Some(5)), || {
                let (arranco_tx, arranco_rx) = std::sync::mpsc::channel();
                let (db, ruta, img) = (&db, &ruta, &img);
                escaneo = Some(s.spawn(move || {
                    arranco_tx.send(()).unwrap();
                    let existente = db.get_by_path(ruta).unwrap().unwrap();
                    crate::indexer::scanner::refresh_sidecar(db, img, "image", &existente);
                }));
                // Se espera a que el escaneo arranque y se le da margen para que,
                // sin candado, alcance a leer el sidecar transitorio y escribir la
                // cache antes de que el guardado revierta.
                arranco_rx.recv().unwrap();
                std::thread::sleep(std::time::Duration::from_millis(50));
                Err("boom".into())
            });
            // El join va afuera del cierre: adentro, con el candado, sería un
            // interbloqueo.
            escaneo.unwrap().join().unwrap();
            r
        });

        assert_eq!(r, Err("boom".to_string()));
        db.get_by_path(&ruta).unwrap().unwrap().rating
    }

    #[test]
    fn un_escaneo_durante_un_guardado_fallido_no_deja_el_valor_sin_confirmar_con_sidecar_previo() {
        let rating = puntaje_en_cache_tras_un_escaneo_durante_un_guardado_fallido(
            "carrera-previo",
            Some(PREVIO),
            Some(2),
        );

        assert_eq!(
            rating,
            Some(2),
            "la cache debe conservar el valor confirmado"
        );
    }

    #[test]
    fn un_escaneo_durante_un_guardado_fallido_no_deja_el_valor_sin_confirmar_sin_sidecar_previo() {
        let rating = puntaje_en_cache_tras_un_escaneo_durante_un_guardado_fallido(
            "carrera-sin-previo",
            None,
            None,
        );

        assert_eq!(
            rating, None,
            "sin sidecar previo el valor transitorio quedaría pegado para siempre"
        );
    }

    fn foto_con_fecha(path: &str, created_at: &str) -> MediaItem {
        MediaItem {
            id: 0,
            original_path: path.to_string(),
            thumbnail_path: format!("{path}.thumb"),
            media_type: "image".to_string(),
            created_at: created_at.to_string(),
            file_size: 1,
            rating: None,
            tags: Vec::new(),
            date_precision: None,
            description: None,
        }
    }

    #[test]
    fn el_desplazamiento_en_lote_informa_cuantas_movio_y_saltea_las_no_indexadas() {
        let db = Database::in_memory().unwrap();
        db.insert_or_update_media(&foto_con_fecha("/a.jpg", "2024-01-31 23:00:00"))
            .unwrap();
        db.insert_or_update_media(&foto_con_fecha("/b.jpg", "2024-03-15 10:00:00"))
            .unwrap();

        let paths = vec![
            "/a.jpg".to_string(),
            "/no-esta.jpg".to_string(),
            "/b.jpg".to_string(),
        ];
        let reporte = shift_capture_dates_impl(&db, &paths, 2 * 3_600, false).unwrap();

        assert_eq!(reporte.updated, 2);
        assert!(reporte.xmp_errors.is_empty());
        assert_eq!(
            db.get_by_path("/a.jpg").unwrap().unwrap().created_at,
            "2024-02-01 01:00:00"
        );
        assert_eq!(
            db.get_by_path("/b.jpg").unwrap().unwrap().created_at,
            "2024-03-15 12:00:00"
        );
    }

    #[test]
    fn el_desplazamiento_en_lote_sin_rutas_no_mueve_nada() {
        let db = Database::in_memory().unwrap();
        let reporte = shift_capture_dates_impl(&db, &[], 60, false).unwrap();
        assert_eq!(reporte.updated, 0);
        assert!(reporte.xmp_errors.is_empty());
    }

    fn carpeta_temporal(nombre: &str) -> std::path::PathBuf {
        let dir =
            std::env::temp_dir().join(format!("vasak-gallery-{nombre}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn el_export_al_sidecar_refleja_la_fecha_vigente_del_indice_y_no_una_vieja() {
        let dir = carpeta_temporal("export-vigente");
        let imagen = dir.join("a.jpg");
        let ruta = imagen.to_string_lossy().to_string();
        let db = Database::in_memory().unwrap();
        db.insert_or_update_media(&foto_con_fecha(&ruta, "2024-03-15 10:00:00"))
            .unwrap();

        export_capture_date_to_sidecar(&db, &imagen).unwrap();
        let primero = xmp::parse_xmp(&xmp::read_sidecar_raw(&imagen).unwrap().unwrap());
        assert_eq!(primero.capture_date.as_deref(), Some("2024-03-15T10:00:00"));

        // Una edición individual entra entre la transacción del lote y su export.
        db.set_capture_date(&ruta, "1987-06-01 00:00:00", "month")
            .unwrap();
        export_capture_date_to_sidecar(&db, &imagen).unwrap();

        let segundo = xmp::parse_xmp(&xmp::read_sidecar_raw(&imagen).unwrap().unwrap());
        assert_eq!(segundo.capture_date.as_deref(), Some("1987-06"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn el_export_de_una_ruta_no_indexada_no_hace_nada_ni_crea_sidecar() {
        let dir = carpeta_temporal("export-sin-fila");
        let imagen = dir.join("fantasma.jpg");
        let db = Database::in_memory().unwrap();

        export_capture_date_to_sidecar(&db, &imagen).unwrap();

        assert!(xmp::read_sidecar_raw(&imagen).unwrap().is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn el_lote_con_xmp_escribe_en_el_sidecar_la_fecha_desplazada() {
        let dir = carpeta_temporal("lote-xmp");
        let imagen = dir.join("b.jpg");
        let ruta = imagen.to_string_lossy().to_string();
        let db = Database::in_memory().unwrap();
        db.insert_or_update_media(&foto_con_fecha(&ruta, "2024-01-31 23:00:00"))
            .unwrap();

        let reporte = shift_capture_dates_impl(&db, &[ruta], 2 * 3_600, true).unwrap();

        assert_eq!(reporte.updated, 1);
        assert!(reporte.xmp_errors.is_empty(), "{:?}", reporte.xmp_errors);
        let leido = xmp::parse_xmp(&xmp::read_sidecar_raw(&imagen).unwrap().unwrap());
        assert_eq!(leido.capture_date.as_deref(), Some("2024-02-01T01:00:00"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn el_candado_mantiene_sidecar_y_indice_consistentes_bajo_concurrencia() {
        let dir = carpeta_temporal("candado-concurrente");
        let imagen = dir.join("x.jpg");
        let ruta = imagen.to_string_lossy().to_string();
        let db = Database::in_memory().unwrap();
        db.insert_or_update_media(&foto_con_fecha(&ruta, "2024-03-15 10:00:00"))
            .unwrap();

        for vuelta in 0..100 {
            // Estado de partida: el índice y el sidecar en V1.
            db.set_capture_date(&ruta, "2024-03-15 10:00:00", "full")
                .unwrap();
            let v1 = xmp::update_xmp(
                "",
                &SidecarEdit::CaptureDate(Some("2024-03-15T10:00:00".to_string())),
            );
            xmp::write_sidecar_atomic(&imagen, &v1).unwrap();

            std::thread::scope(|s| {
                // A: edición individual con XMP a V2 (sidecar y índice bajo el candado).
                let a = s.spawn(|| {
                    commit_sidecar_edit(
                        &test_db(),
                        &imagen,
                        SidecarEdit::CaptureDate(Some("2025-07-20T08:30:00".to_string())),
                        || {
                            db.set_capture_date(&ruta, "2025-07-20 08:30:00", "full")
                                .map(|_| ())
                                .map_err(|e| e.to_string())
                        },
                    )
                });
                // B: exportación del lote, que relee el índice bajo el mismo candado.
                let b = s.spawn(|| export_capture_date_to_sidecar(&db, &imagen));
                a.join().unwrap().unwrap();
                b.join().unwrap().unwrap();
            });

            // Sea cual sea el orden, el sidecar dice lo mismo que el índice.
            let (created_at, precision) = db.capture_date_of(&ruta).unwrap().unwrap();
            let esperado = capture_date::xmp_datetime(
                &created_at,
                capture_date::Precision::from_column(precision.as_deref().unwrap_or("full")),
            );
            let sidecar = xmp::parse_xmp(&xmp::read_sidecar_raw(&imagen).unwrap().unwrap());
            assert_eq!(
                sidecar.capture_date, esperado,
                "vuelta {vuelta}: sidecar e índice se desincronizaron"
            );
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    // ── Etiquetas jerárquicas: la orquestación sobre la biblioteca ───────────

    fn lista(v: &[&str]) -> Vec<String> {
        v.iter().map(|t| t.to_string()).collect()
    }

    /// Siembra una imagen del directorio con sus etiquetas, en la base y en el
    /// sidecar (la verdad de cada foto), y devuelve su ruta.
    fn foto_con_etiquetas(
        db: &Database,
        dir: &DirTemporal,
        nombre: &str,
        etiquetas: &[&str],
    ) -> PathBuf {
        let ruta = dir.0.join(nombre);
        let texto = ruta.to_string_lossy().to_string();
        db.insert_or_update_media(&item(&texto, "2024-03-15 10:00:00"))
            .unwrap();
        db.set_tags(&texto, &lista(etiquetas)).unwrap();
        if !etiquetas.is_empty() {
            commit_sidecar_edit(
                &test_db(),
                &ruta,
                SidecarEdit::Tags(lista(etiquetas)),
                || Ok(()),
            )
            .unwrap();
        }
        ruta
    }

    fn en_base(db: &Database, ruta: &Path) -> Vec<String> {
        db.get_by_path(&ruta.to_string_lossy())
            .unwrap()
            .unwrap()
            .tags
    }

    fn en_sidecar(ruta: &Path) -> Option<Vec<String>> {
        xmp::read_sidecar(ruta).map(|m| m.tags)
    }

    #[test]
    fn el_arbol_de_etiquetas_trae_intermedios_en_cero_y_hojas_con_su_cuenta() {
        let db = Database::in_memory().unwrap();
        let dir = DirTemporal::nuevo("arbol");
        foto_con_etiquetas(&db, &dir, "a.jpg", &["viaje|japón"]);
        foto_con_etiquetas(&db, &dir, "b.jpg", &["viaje|japón|tokio", "playa"]);
        foto_con_etiquetas(&db, &dir, "c.jpg", &["viaje|japón"]);

        let arbol = list_tags_impl(&db).unwrap();

        let raices: Vec<&str> = arbol.iter().map(|n| n.name.as_str()).collect();
        assert_eq!(raices, vec!["playa", "viaje"]);
        assert_eq!(arbol[0].count, 1);
        let viaje = &arbol[1];
        assert_eq!(viaje.count, 0, "el intermedio no es una etiqueta exacta");
        let japon = &viaje.children[0];
        assert_eq!(japon.path, "viaje|japón");
        assert_eq!(japon.count, 2);
        assert_eq!(japon.children[0].path, "viaje|japón|tokio");
        assert_eq!(japon.children[0].count, 1);
    }

    #[test]
    fn la_biblioteca_sin_etiquetas_da_un_arbol_vacio() {
        let db = Database::in_memory().unwrap();
        let dir = DirTemporal::nuevo("arbol-vacio");
        foto_con_etiquetas(&db, &dir, "a.jpg", &[]);

        assert!(list_tags_impl(&db).unwrap().is_empty());
    }

    #[test]
    fn renombrar_mueve_la_rama_en_la_base_y_en_el_sidecar_y_cuenta_lo_justo() {
        let db = Database::in_memory().unwrap();
        let dir = DirTemporal::nuevo("renombra");
        let a = foto_con_etiquetas(&db, &dir, "a.jpg", &["viaje|japón|tokio", "playa"]);
        let b = foto_con_etiquetas(&db, &dir, "b.jpg", &["viaje"]);
        let c = foto_con_etiquetas(&db, &dir, "c.jpg", &["viajes", "playa"]);
        let d = foto_con_etiquetas(&db, &dir, "d.jpg", &[]);

        let cambiadas =
            rewrite_library(&db, |t| tag_tree::apply_rename(t, "viaje", "vacaciones")).unwrap();

        assert_eq!(cambiadas, 2, "c y d no tienen esa rama");
        assert_eq!(
            en_base(&db, &a),
            lista(&["vacaciones|japón|tokio", "playa"])
        );
        assert_eq!(
            en_sidecar(&a),
            Some(lista(&["vacaciones|japón|tokio", "playa"]))
        );
        assert_eq!(en_base(&db, &b), lista(&["vacaciones"]));
        assert_eq!(en_sidecar(&b), Some(lista(&["vacaciones"])));
        assert_eq!(en_base(&db, &c), lista(&["viajes", "playa"]));
        assert_eq!(en_sidecar(&c), Some(lista(&["viajes", "playa"])));
        assert!(en_base(&db, &d).is_empty());
        assert!(!xmp::sidecar_path(&d).exists(), "d no se toca");
    }

    #[test]
    fn fusionar_funde_las_ramas_y_deduplica() {
        let db = Database::in_memory().unwrap();
        let dir = DirTemporal::nuevo("fusiona");
        let a = foto_con_etiquetas(&db, &dir, "a.jpg", &["viaje|japón", "vacaciones"]);
        let b = foto_con_etiquetas(&db, &dir, "b.jpg", &["viaje|japón|tokio"]);

        let cambiadas = rewrite_library(&db, |t| {
            tag_tree::apply_rename(t, "viaje|japón", "vacaciones")
        })
        .unwrap();

        assert_eq!(cambiadas, 2);
        assert_eq!(en_base(&db, &a), lista(&["vacaciones"]));
        assert_eq!(en_sidecar(&a), Some(lista(&["vacaciones"])));
        assert_eq!(en_base(&db, &b), lista(&["vacaciones|tokio"]));
        assert_eq!(en_sidecar(&b), Some(lista(&["vacaciones|tokio"])));
    }

    #[test]
    fn borrar_se_lleva_la_descendencia_y_deja_a_viajes() {
        let db = Database::in_memory().unwrap();
        let dir = DirTemporal::nuevo("borra-tag");
        let a = foto_con_etiquetas(&db, &dir, "a.jpg", &["viaje|japón", "playa", "viajes"]);
        let b = foto_con_etiquetas(&db, &dir, "b.jpg", &["playa"]);

        let cambiadas = rewrite_library(&db, |t| tag_tree::apply_delete(t, "viaje")).unwrap();

        assert_eq!(cambiadas, 1);
        assert_eq!(en_base(&db, &a), lista(&["playa", "viajes"]));
        assert_eq!(en_sidecar(&a), Some(lista(&["playa", "viajes"])));
        assert_eq!(en_base(&db, &b), lista(&["playa"]));
    }

    #[test]
    fn borrar_la_ultima_etiqueta_deja_la_imagen_sin_etiquetas() {
        let db = Database::in_memory().unwrap();
        let dir = DirTemporal::nuevo("borra-ultima");
        let a = foto_con_etiquetas(&db, &dir, "a.jpg", &["viaje"]);

        assert_eq!(
            rewrite_library(&db, |t| tag_tree::apply_delete(t, "viaje")).unwrap(),
            1
        );

        assert!(en_base(&db, &a).is_empty());
        assert_eq!(en_sidecar(&a), Some(Vec::new()));
    }

    #[test]
    fn si_no_cambia_nada_no_se_cuenta_ni_se_escribe() {
        let db = Database::in_memory().unwrap();
        let dir = DirTemporal::nuevo("sin-cambios");
        let a = foto_con_etiquetas(&db, &dir, "a.jpg", &["playa"]);
        let antes = xmp::read_sidecar_raw(&a).unwrap();

        let cambiadas = rewrite_library(&db, |t| tag_tree::apply_delete(t, "viaje")).unwrap();

        assert_eq!(cambiadas, 0);
        assert_eq!(xmp::read_sidecar_raw(&a).unwrap(), antes);
    }

    #[test]
    fn si_el_sidecar_no_se_puede_escribir_corta_con_error_y_no_toca_la_base() {
        let db = Database::in_memory().unwrap();
        let dir = DirTemporal::nuevo("corta");
        let a = foto_con_etiquetas(&db, &dir, "a.jpg", &["viaje"]);
        // Un directorio donde va el sidecar: escribirlo falla.
        std::fs::remove_file(xmp::sidecar_path(&a)).unwrap();
        std::fs::create_dir(xmp::sidecar_path(&a)).unwrap();

        let r = rewrite_library(&db, |t| tag_tree::apply_rename(t, "viaje", "vacaciones"));

        assert!(r.is_err());
        assert_eq!(en_base(&db, &a), lista(&["viaje"]));
    }

    #[test]
    fn renombrar_con_una_etiqueta_vacia_falla_sin_tocar_la_base() {
        assert!(rename_tag(String::new(), "x".into()).is_err());
        assert!(rename_tag("x".into(), " | ".into()).is_err());
        assert!(rename_tag("  ".into(), "  ".into()).is_err());
    }

    #[test]
    fn borrar_una_etiqueta_vacia_falla_sin_tocar_la_base() {
        assert!(delete_tag(String::new()).is_err());
        assert!(delete_tag(" | ".into()).is_err());
    }

    #[test]
    fn la_reescritura_parte_del_sidecar_y_no_de_la_cache_vieja() {
        let db = Database::in_memory().unwrap();
        let dir = DirTemporal::nuevo("parte-del-sidecar");
        // La cache quedó con ["a","old"]; otra aplicación dejó ["a","new"] en el sidecar.
        let ruta = foto_con_etiquetas(&db, &dir, "a.jpg", &["a", "old"]);
        let externo = xmp::build_xmp(&xmp::XmpMetadata {
            tags: lista(&["a", "new"]),
            ..Default::default()
        });
        xmp::write_sidecar_atomic(&ruta, &externo).unwrap();

        let cambiadas = rewrite_library(&db, |t| tag_tree::apply_rename(t, "a", "b")).unwrap();

        assert_eq!(cambiadas, 1);
        assert_eq!(en_sidecar(&ruta), Some(lista(&["b", "new"])));
        assert_eq!(en_base(&db, &ruta), lista(&["b", "new"]));
    }

    #[test]
    fn sin_sidecar_la_reescritura_parte_de_la_cache() {
        let db = Database::in_memory().unwrap();
        let dir = DirTemporal::nuevo("sin-sidecar");
        let ruta = foto_con_etiquetas(&db, &dir, "a.jpg", &[]);
        db.set_tags(&ruta.to_string_lossy(), &lista(&["a", "x"]))
            .unwrap();
        assert!(!xmp::sidecar_path(&ruta).exists());

        let cambiadas = rewrite_library(&db, |t| tag_tree::apply_rename(t, "a", "b")).unwrap();

        assert_eq!(cambiadas, 1);
        assert_eq!(en_base(&db, &ruta), lista(&["b", "x"]));
        assert_eq!(en_sidecar(&ruta), Some(lista(&["b", "x"])));
    }

    #[test]
    fn una_grafia_vieja_se_reescribe_sin_contar_como_cambio_si_nada_se_mueve() {
        let db = Database::in_memory().unwrap();
        let dir = DirTemporal::nuevo("grafia-sin-cambio");
        let ruta = foto_con_etiquetas(&db, &dir, "a.jpg", &["playa | sol"]);
        let antes = xmp::read_sidecar_raw(&ruta).unwrap();

        let cambiadas = rewrite_library(&db, |t| tag_tree::apply_rename(t, "viaje", "x")).unwrap();

        assert_eq!(
            cambiadas, 0,
            "no se reescribe sólo por normalizar la grafía"
        );
        assert_eq!(xmp::read_sidecar_raw(&ruta).unwrap(), antes);
    }

    #[test]
    fn renombrar_hacia_la_propia_descendencia_falla_sin_tocar_la_base() {
        assert!(rename_tag("a".into(), "a|b".into()).is_err());
        assert!(rename_tag(" a ".into(), " a | b | c ".into()).is_err());
    }

    #[test]
    fn mover_una_rama_hacia_arriba_o_a_otra_rama_sigue_valiendo() {
        let db = Database::in_memory().unwrap();
        let dir = DirTemporal::nuevo("mover-rama");
        let ruta = foto_con_etiquetas(&db, &dir, "a.jpg", &["a|b"]);

        rewrite_library(&db, |t| tag_tree::apply_rename(t, "a|b", "a")).unwrap();
        assert_eq!(en_base(&db, &ruta), lista(&["a"]));

        rewrite_library(&db, |t| tag_tree::apply_rename(t, "a", "z|y")).unwrap();
        assert_eq!(en_base(&db, &ruta), lista(&["z|y"]));
        assert_eq!(en_sidecar(&ruta), Some(lista(&["z|y"])));
    }

    // ─── Álbumes ─────────────────────────────────────────────────────────────

    fn indexar(db: &Database, path: &str) -> i64 {
        db.insert_or_update_media(&item(path, "2024-01-01 10:00:00"))
            .unwrap();
        db.get_by_path(path).unwrap().unwrap().id
    }

    #[test]
    fn crear_un_album_normaliza_el_nombre_y_devuelve_el_conteo_en_cero() {
        let db = Database::in_memory().unwrap();

        let album = create_album_impl(&db, "  Viaje   a  Japón ").unwrap();

        assert_eq!(album.name, "Viaje a Japón");
        assert_eq!(album.item_count, 0);
        let guardado = list_albums_impl(&db).unwrap();
        assert_eq!(guardado.len(), 1);
        assert_eq!(guardado[0].id, album.id);
        assert_eq!(guardado[0].name, "Viaje a Japón");
    }

    #[test]
    fn crear_un_album_con_nombre_en_blanco_es_un_error_y_no_crea_nada() {
        let db = Database::in_memory().unwrap();

        assert!(create_album_impl(&db, "   ").is_err());
        assert!(create_album_impl(&db, "").is_err());
        assert!(list_albums_impl(&db).unwrap().is_empty());
    }

    #[test]
    fn renombrar_normaliza_y_cambia_el_nombre() {
        let db = Database::in_memory().unwrap();
        let album = create_album_impl(&db, "Viejo").unwrap();

        rename_album_impl(&db, album.id, "  Nuevo   nombre ").unwrap();

        assert_eq!(list_albums_impl(&db).unwrap()[0].name, "Nuevo nombre");
    }

    #[test]
    fn renombrar_con_nombre_vacio_es_un_error_y_conserva_el_nombre() {
        let db = Database::in_memory().unwrap();
        let album = create_album_impl(&db, "Intacto").unwrap();

        assert!(rename_album_impl(&db, album.id, "  ").is_err());

        assert_eq!(list_albums_impl(&db).unwrap()[0].name, "Intacto");
    }

    #[test]
    fn renombrar_un_album_inexistente_dice_que_no_lo_encontro() {
        let db = Database::in_memory().unwrap();

        let error = rename_album_impl(&db, 42, "Algo").unwrap_err();

        assert_eq!(error, "No se encontró el álbum 42");
    }

    #[test]
    fn borrar_un_album_inexistente_no_es_un_error() {
        let db = Database::in_memory().unwrap();

        assert!(delete_album_impl(&db, 42).is_ok());
    }

    #[test]
    fn borrar_un_album_lo_saca_de_la_lista_y_deja_las_fotos() {
        let db = Database::in_memory().unwrap();
        let foto = indexar(&db, "/a.jpg");
        let album = create_album_impl(&db, "Efimero").unwrap();
        add_to_album_impl(&db, album.id, &[foto]).unwrap();

        delete_album_impl(&db, album.id).unwrap();

        assert!(list_albums_impl(&db).unwrap().is_empty());
        assert!(db.get_by_path("/a.jpg").unwrap().is_some());
    }

    #[test]
    fn agregar_a_un_album_que_no_existe_es_un_error() {
        let db = Database::in_memory().unwrap();
        let foto = indexar(&db, "/a.jpg");

        let error = add_to_album_impl(&db, 42, &[foto]).unwrap_err();

        assert_eq!(error, "No se encontró el álbum 42");
    }

    #[test]
    fn agregar_es_idempotente_y_cuenta_solo_los_nuevos() {
        let db = Database::in_memory().unwrap();
        let a = indexar(&db, "/a.jpg");
        let b = indexar(&db, "/b.jpg");
        let album = create_album_impl(&db, "Idem").unwrap();

        assert_eq!(add_to_album_impl(&db, album.id, &[a, b]).unwrap(), 2);
        assert_eq!(add_to_album_impl(&db, album.id, &[a, b]).unwrap(), 0);

        assert_eq!(album_items_impl(&db, album.id).unwrap().len(), 2);
        assert_eq!(list_albums_impl(&db).unwrap()[0].item_count, 2);
    }

    #[test]
    fn la_misma_foto_va_a_dos_albumes_y_quitarla_de_uno_no_toca_el_otro() {
        let db = Database::in_memory().unwrap();
        let foto = indexar(&db, "/a.jpg");
        let uno = create_album_impl(&db, "Uno").unwrap();
        let dos = create_album_impl(&db, "Dos").unwrap();
        add_to_album_impl(&db, uno.id, &[foto]).unwrap();
        add_to_album_impl(&db, dos.id, &[foto]).unwrap();

        assert_eq!(remove_from_album_impl(&db, uno.id, &[foto]).unwrap(), 1);

        assert!(album_items_impl(&db, uno.id).unwrap().is_empty());
        let en_dos = album_items_impl(&db, dos.id).unwrap();
        assert_eq!(en_dos.len(), 1);
        assert_eq!(en_dos[0].original_path, "/a.jpg");
        assert!(db.get_by_path("/a.jpg").unwrap().is_some());
    }

    // ── set_description: sidecar y cache se mueven juntos (#88) ───────────────

    /// El mismo cierre que usa el comando `set_description` para la cache.
    fn nota_en_cache<'a>(
        db: &'a Database,
        ruta: &'a Path,
        nota: Option<&'a str>,
    ) -> impl FnOnce() -> Result<(), String> + 'a {
        move || {
            db.set_description(&ruta.to_string_lossy(), nota)
                .map_err(|e| format!("Database error: {e}"))
        }
    }

    fn foto_indexada(db: &Database, dir: &DirTemporal) -> PathBuf {
        let ruta = dir.imagen();
        db.insert_or_update_media(&item(&ruta.to_string_lossy(), "2024-03-15 10:00:00"))
            .unwrap();
        ruta
    }

    fn nota_en_base(db: &Database, ruta: &Path) -> Option<String> {
        db.get_by_path(&ruta.to_string_lossy())
            .unwrap()
            .unwrap()
            .description
    }

    #[test]
    fn fijar_la_descripcion_la_escribe_en_el_sidecar_y_en_la_cache() {
        let db = Database::in_memory().unwrap();
        let dir = DirTemporal::nuevo("nota-ok");
        let img = foto_indexada(&db, &dir);

        commit_sidecar_edit(
            &test_db(),
            &img,
            SidecarEdit::Description(Some("Mi nota".into())),
            nota_en_cache(&db, &img, Some("Mi nota")),
        )
        .unwrap();

        assert_eq!(
            xmp::read_sidecar(&img).unwrap().description.as_deref(),
            Some("Mi nota")
        );
        assert_eq!(nota_en_base(&db, &img).as_deref(), Some("Mi nota"));
    }

    #[test]
    fn fijar_la_descripcion_conserva_el_puntaje_y_las_etiquetas_del_sidecar() {
        let db = Database::in_memory().unwrap();
        let dir = DirTemporal::nuevo("nota-conserva");
        let img = foto_indexada(&db, &dir);
        std::fs::write(xmp::sidecar_path(&img), PREVIO).unwrap();

        commit_sidecar_edit(
            &test_db(),
            &img,
            SidecarEdit::Description(Some("Nota".into())),
            nota_en_cache(&db, &img, Some("Nota")),
        )
        .unwrap();

        let m = xmp::read_sidecar(&img).unwrap();
        assert_eq!(m.rating, Some(2));
        assert_eq!(m.description.as_deref(), Some("Nota"));
    }

    #[test]
    fn limpiar_la_descripcion_la_saca_del_sidecar_y_de_la_cache() {
        let db = Database::in_memory().unwrap();
        let dir = DirTemporal::nuevo("nota-limpia");
        let img = foto_indexada(&db, &dir);
        commit_sidecar_edit(
            &test_db(),
            &img,
            SidecarEdit::Description(Some("x".into())),
            nota_en_cache(&db, &img, Some("x")),
        )
        .unwrap();

        commit_sidecar_edit(
            &test_db(),
            &img,
            SidecarEdit::Description(None),
            nota_en_cache(&db, &img, None),
        )
        .unwrap();

        assert_eq!(xmp::read_sidecar(&img).unwrap().description, None);
        assert_eq!(nota_en_base(&db, &img), None);
    }

    #[test]
    fn si_la_cache_falla_la_descripcion_del_sidecar_vuelve_al_valor_previo() {
        let db = Database::in_memory().unwrap();
        let dir = DirTemporal::nuevo("nota-rollback");
        let img = foto_indexada(&db, &dir);
        commit_sidecar_edit(
            &test_db(),
            &img,
            SidecarEdit::Description(Some("previa".into())),
            nota_en_cache(&db, &img, Some("previa")),
        )
        .unwrap();
        let antes = std::fs::read_to_string(xmp::sidecar_path(&img)).unwrap();

        let r = commit_sidecar_edit(
            &test_db(),
            &img,
            SidecarEdit::Description(Some("nueva".into())),
            || Err("boom".into()),
        );

        assert_eq!(r, Err("boom".to_string()));
        let despues = std::fs::read_to_string(xmp::sidecar_path(&img)).unwrap();
        assert_eq!(despues, antes, "el sidecar debe quedar byte a byte igual");
        assert_eq!(
            xmp::read_sidecar(&img).unwrap().description.as_deref(),
            Some("previa")
        );
        assert_eq!(nota_en_base(&db, &img).as_deref(), Some("previa"));
    }

    #[test]
    fn si_la_cache_falla_y_no_habia_sidecar_la_descripcion_no_deja_ninguno() {
        let dir = DirTemporal::nuevo("nota-sin-sidecar");
        let img = dir.imagen();

        let r = commit_sidecar_edit(
            &test_db(),
            &img,
            SidecarEdit::Description(Some("nota".into())),
            || Err("boom".into()),
        );

        assert_eq!(r, Err("boom".to_string()));
        assert!(!xmp::sidecar_path(&img).exists());
    }

    // ── set_description devuelve la nota canónica (CodeRabbit, #101) ──────────

    #[test]
    fn set_description_devuelve_la_nota_normalizada_y_es_la_que_se_guarda() {
        let db = Database::in_memory().unwrap();
        let dir = DirTemporal::nuevo("nota-canonica");
        let img = foto_indexada(&db, &dir);
        let ruta = img.to_string_lossy().to_string();

        // Un tabulador vertical no es XML válido: el backend lo saca y recorta.
        let r = set_description_impl(&db, &ruta, Some("  a\u{b}b  ".into())).unwrap();

        assert_eq!(r.as_deref(), Some("ab"));
        assert_eq!(nota_en_base(&db, &img).as_deref(), Some("ab"));
        assert_eq!(
            xmp::read_sidecar(&img).unwrap().description.as_deref(),
            Some("ab")
        );
    }

    #[test]
    fn set_description_con_una_nota_en_blanco_devuelve_none_y_limpia() {
        let db = Database::in_memory().unwrap();
        let dir = DirTemporal::nuevo("nota-canonica-vacia");
        let img = foto_indexada(&db, &dir);
        let ruta = img.to_string_lossy().to_string();
        set_description_impl(&db, &ruta, Some("previa".into())).unwrap();

        assert_eq!(
            set_description_impl(&db, &ruta, Some("\u{b} \n".into())),
            Ok(None)
        );
        assert_eq!(set_description_impl(&db, &ruta, None), Ok(None));

        assert_eq!(nota_en_base(&db, &img), None);
        assert_eq!(xmp::read_sidecar(&img).unwrap().description, None);
    }

    // ── Edición no destructiva: get_edits / set_edits / render_edited_preview ──

    /// Carpeta temporal única que se borra al soltarse, pase lo que pase.
    struct CarpetaDeEdicion(PathBuf);

    impl CarpetaDeEdicion {
        fn nueva(nombre: &str) -> Self {
            let nanos = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos();
            let dir = std::env::temp_dir().join(format!(
                "vasak-gallery-edits-{nombre}-{}-{nanos}",
                std::process::id()
            ));
            std::fs::create_dir_all(&dir).unwrap();
            CarpetaDeEdicion(dir)
        }

        fn ruta(&self, nombre: &str) -> String {
            self.0.join(nombre).to_string_lossy().to_string()
        }

        /// Un PNG `w`×`h` de un solo color, escrito de verdad en disco.
        fn png(&self, nombre: &str, w: u32, h: u32, rgb: [u8; 3]) -> String {
            let ruta = self.ruta(nombre);
            image::RgbImage::from_pixel(w, h, image::Rgb(rgb))
                .save(&ruta)
                .unwrap();
            ruta
        }
    }

    impl Drop for CarpetaDeEdicion {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn edicion_de_prueba() -> EditSettings {
        EditSettings {
            rotation: 90,
            brightness: 1.5,
            ..EditSettings::default()
        }
    }

    #[test]
    fn get_edits_sin_sidecar_devuelve_lo_neutro() {
        let dir = CarpetaDeEdicion::nueva("sin-sidecar");
        let ruta = dir.ruta("foto.jpg");
        assert_eq!(
            get_edits_con(&test_db(), &ruta),
            Ok(EditSettings::default())
        );
    }

    #[test]
    fn get_edits_con_un_sidecar_ilegible_da_error_y_no_lo_neutro() {
        let dir = CarpetaDeEdicion::nueva("sidecar-ilegible");
        let ruta = dir.ruta("foto.jpg");
        // Un directorio en la ruta del sidecar: leerlo falla con un error que no
        // es «no existe».
        std::fs::create_dir(xmp::sidecar_path(Path::new(&ruta))).unwrap();

        let res = get_edits_con(&test_db(), &ruta);

        assert!(
            res.is_err(),
            "un sidecar ilegible no es «sin ediciones»: {res:?}"
        );
    }

    #[test]
    fn la_vista_previa_de_una_ruta_no_indexada_se_rechaza_aunque_el_archivo_exista() {
        let dir = CarpetaDeEdicion::nueva("preview-no-indexada");
        let ruta = dir.png("foto.png", 8, 6, [10, 20, 30]);
        let db = Database::in_memory().unwrap();

        let res = render_edited_preview_checked_impl(&db, &ruta, None);

        let err = res.expect_err("una ruta fuera del índice no se decodifica");
        assert!(err.contains("no está en el índice"), "{err}");
    }

    #[test]
    fn la_vista_previa_de_una_foto_indexada_devuelve_un_data_uri() {
        let dir = CarpetaDeEdicion::nueva("preview-indexada");
        let ruta = dir.png("foto.png", 8, 6, [10, 20, 30]);
        let db = Database::in_memory().unwrap();
        sembrar(&db, &ruta, "2024-01-01 10:00:00", 0);

        let res = render_edited_preview_checked_impl(&db, &ruta, None);

        assert!(res.unwrap().starts_with("data:image/jpeg;base64,"));
    }

    #[test]
    fn set_edits_persiste_y_devuelve_lo_normalizado() {
        let dir = CarpetaDeEdicion::nueva("persiste");
        let ruta = dir.ruta("foto.jpg");
        let cruda = EditSettings {
            rotation: 450,
            brightness: 9.0,
            ..EditSettings::default()
        };

        let devuelto =
            set_edits_impl(&test_db(), ruta.clone(), cruda, EditSettings::default()).unwrap();

        assert_eq!(devuelto, cruda.normalize());
        assert_eq!(devuelto.rotation, 90);
        assert_eq!(devuelto.brightness, 2.0);
        // Lo que quedó en el sidecar es lo normalizado, y get_edits lo lee igual.
        assert_eq!(get_edits_con(&test_db(), &ruta), Ok(devuelto));
    }

    #[test]
    fn set_edits_con_identidad_no_deja_develop_en_el_sidecar() {
        let dir = CarpetaDeEdicion::nueva("identidad");
        let ruta = dir.ruta("foto.jpg");
        let guardada = set_edits_impl(
            &test_db(),
            ruta.clone(),
            edicion_de_prueba(),
            EditSettings::default(),
        )
        .unwrap();
        assert!(xmp::read_sidecar(Path::new(&ruta))
            .unwrap()
            .develop
            .is_some());

        let devuelto =
            set_edits_impl(&test_db(), ruta.clone(), EditSettings::default(), guardada).unwrap();

        assert_eq!(devuelto, EditSettings::default());
        let meta = xmp::read_sidecar(Path::new(&ruta)).unwrap();
        assert_eq!(meta.develop, None);
        let crudo = xmp::read_sidecar_raw(Path::new(&ruta)).unwrap().unwrap();
        assert!(!crudo.contains("<vsk:Develop"), "{crudo}");
        assert_eq!(
            get_edits_con(&test_db(), &ruta),
            Ok(EditSettings::default())
        );
    }

    #[test]
    fn set_edits_con_algo_que_normaliza_a_neutro_tambien_limpia() {
        let dir = CarpetaDeEdicion::nueva("neutro-normalizado");
        let ruta = dir.ruta("foto.jpg");
        let guardada = set_edits_impl(
            &test_db(),
            ruta.clone(),
            edicion_de_prueba(),
            EditSettings::default(),
        )
        .unwrap();

        // 360° y un recorte de cuadro entero equivalen a no editar.
        let casi = EditSettings {
            rotation: 360,
            crop: Some(crate::indexer::edits::CropRect::FULL),
            ..EditSettings::default()
        };
        set_edits_impl(&test_db(), ruta.clone(), casi, guardada).unwrap();

        assert_eq!(xmp::read_sidecar(Path::new(&ruta)).unwrap().develop, None);
    }

    #[test]
    fn set_edits_conserva_el_resto_del_sidecar() {
        let dir = CarpetaDeEdicion::nueva("conserva");
        let ruta = dir.ruta("foto.jpg");
        let previo = xmp::XmpMetadata {
            rating: Some(4),
            tags: vec!["Playa".to_string()],
            description: Some("Una nota".to_string()),
            ..xmp::XmpMetadata::default()
        };
        xmp::write_sidecar(Path::new(&ruta), &previo).unwrap();

        set_edits_impl(
            &test_db(),
            ruta.clone(),
            edicion_de_prueba(),
            EditSettings::default(),
        )
        .unwrap();

        let meta = xmp::read_sidecar(Path::new(&ruta)).unwrap();
        assert_eq!(meta.rating, Some(4));
        assert_eq!(meta.tags, vec!["Playa".to_string()]);
        assert_eq!(meta.description.as_deref(), Some("Una nota"));
        assert_eq!(meta.develop, Some(edicion_de_prueba()));
    }

    #[test]
    fn set_edits_no_toca_el_archivo_original() {
        let dir = CarpetaDeEdicion::nueva("original");
        let ruta = dir.png("foto.png", 4, 4, [10, 20, 30]);
        let antes = std::fs::read(&ruta).unwrap();

        set_edits_impl(
            &test_db(),
            ruta.clone(),
            edicion_de_prueba(),
            EditSettings::default(),
        )
        .unwrap();

        assert_eq!(std::fs::read(&ruta).unwrap(), antes);
    }

    #[test]
    fn set_edits_en_un_directorio_inexistente_da_error() {
        let dir = CarpetaDeEdicion::nueva("inexistente");
        let ruta = dir.ruta("no-existe/foto.jpg");
        assert!(set_edits_impl(
            &test_db(),
            ruta,
            edicion_de_prueba(),
            EditSettings::default()
        )
        .is_err());
    }

    // ── Concurrencia optimista (#113): set_edits no pisa un cambio que no vio ──

    fn edicion_ajena() -> EditSettings {
        EditSettings {
            rotation: 270,
            brightness: 0.7,
            ..EditSettings::default()
        }
    }

    #[test]
    fn set_edits_con_la_baseline_vieja_rechaza_y_no_pisa_el_cambio_ajeno() {
        let dir = CarpetaDeEdicion::nueva("conflicto");
        let ruta = dir.ruta("foto.jpg");
        // El editor cargó una baseline neutra...
        let base_vieja = EditSettings::default();
        // ...y otra escritura dejó ediciones en el sidecar antes del guardado.
        set_edits_impl(
            &test_db(),
            ruta.clone(),
            edicion_ajena(),
            EditSettings::default(),
        )
        .unwrap();

        let res = set_edits_impl(&test_db(), ruta.clone(), edicion_de_prueba(), base_vieja);

        assert_eq!(res, Err(EDITS_CONFLICT_MSG.to_string()));
        // El disco sigue con lo de la otra escritura, no con la edición nueva.
        assert_eq!(
            get_edits_con(&test_db(), &ruta),
            Ok(edicion_ajena().normalize())
        );
    }

    #[test]
    fn set_edits_con_una_baseline_con_ediciones_tambien_detecta_el_conflicto() {
        let dir = CarpetaDeEdicion::nueva("conflicto-con-base");
        let ruta = dir.ruta("foto.jpg");
        let base = set_edits_impl(
            &test_db(),
            ruta.clone(),
            edicion_de_prueba(),
            EditSettings::default(),
        )
        .unwrap();
        // Otra escritura cambia las ediciones guardadas.
        set_edits_impl(&test_db(), ruta.clone(), edicion_ajena(), base).unwrap();

        let res = set_edits_impl(
            &test_db(),
            ruta.clone(),
            EditSettings {
                rotation: 180,
                ..EditSettings::default()
            },
            base,
        );

        assert_eq!(res, Err(EDITS_CONFLICT_MSG.to_string()));
        assert_eq!(
            get_edits_con(&test_db(), &ruta),
            Ok(edicion_ajena().normalize())
        );
    }

    #[test]
    fn set_edits_con_una_edicion_casi_neutra_no_da_falso_conflicto_al_guardar_de_nuevo() {
        let dir = CarpetaDeEdicion::nueva("casi-neutra");
        let ruta = dir.ruta("foto.jpg");
        // Dentro de la tolerancia de `is_identity` pero que `normalize` no colapsa.
        let casi = EditSettings {
            brightness: 1.00005,
            ..EditSettings::default()
        };
        let base = set_edits_impl(&test_db(), ruta.clone(), casi, EditSettings::default()).unwrap();
        // No dejó `vsk:Develop`: en disco es lo neutro.
        assert_eq!(xmp::read_sidecar(Path::new(&ruta)).unwrap().develop, None);

        // El editor cargó lo que devolvió el guardado; guardar otra vez no choca.
        let res = set_edits_impl(&test_db(), ruta.clone(), edicion_de_prueba(), base);

        assert_eq!(res, Ok(edicion_de_prueba().normalize()));
    }

    #[test]
    fn set_edits_con_la_baseline_al_dia_guarda() {
        let dir = CarpetaDeEdicion::nueva("base-al-dia");
        let ruta = dir.ruta("foto.jpg");
        let base = set_edits_impl(
            &test_db(),
            ruta.clone(),
            edicion_ajena(),
            EditSettings::default(),
        )
        .unwrap();

        let res = set_edits_impl(&test_db(), ruta.clone(), edicion_de_prueba(), base);

        assert_eq!(res, Ok(edicion_de_prueba().normalize()));
        assert_eq!(
            get_edits_con(&test_db(), &ruta),
            Ok(edicion_de_prueba().normalize())
        );
    }

    #[test]
    fn set_edits_un_conflicto_conserva_el_resto_del_sidecar() {
        let dir = CarpetaDeEdicion::nueva("conflicto-conserva");
        let ruta = dir.ruta("foto.jpg");
        let previo = xmp::XmpMetadata {
            rating: Some(4),
            tags: vec!["Playa".to_string()],
            develop: Some(edicion_ajena()),
            ..xmp::XmpMetadata::default()
        };
        xmp::write_sidecar(Path::new(&ruta), &previo).unwrap();

        let res = set_edits_impl(
            &test_db(),
            ruta.clone(),
            edicion_de_prueba(),
            EditSettings::default(),
        );

        assert!(res.is_err());
        let meta = xmp::read_sidecar(Path::new(&ruta)).unwrap();
        assert_eq!(meta.rating, Some(4));
        assert_eq!(meta.tags, vec!["Playa".to_string()]);
        assert_eq!(meta.develop, Some(edicion_ajena()));
    }

    /// Decodifica un data URI JPEG y devuelve su imagen.
    fn imagen_del_data_uri(uri: &str) -> image::DynamicImage {
        use base64::Engine;
        let b64 = uri
            .strip_prefix("data:image/jpeg;base64,")
            .unwrap_or_else(|| panic!("no es un data URI JPEG: {}", &uri[..40.min(uri.len())]));
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(b64)
            .unwrap();
        image::load_from_memory_with_format(&bytes, image::ImageFormat::Jpeg).unwrap()
    }

    #[test]
    fn la_vista_previa_editada_es_un_data_uri_jpeg_con_la_edicion_aplicada() {
        let dir = CarpetaDeEdicion::nueva("preview");
        let ruta = dir.png("foto.png", 40, 20, [200, 200, 200]);
        set_edits_impl(
            &test_db(),
            ruta.clone(),
            EditSettings {
                rotation: 90,
                brightness: 0.5,
                ..EditSettings::default()
            },
            EditSettings::default(),
        )
        .unwrap();

        let uri = render_edited_preview_impl(&test_db(), &ruta, None).unwrap();
        let img = imagen_del_data_uri(&uri);

        // Rotada 90°: 40×20 pasa a 20×40; brillo 0.5: 200 → ~100 (JPEG tolera ±3).
        assert_eq!((img.width(), img.height()), (20, 40));
        let p = image::GenericImageView::get_pixel(&img, 10, 20).0;
        assert!((p[0] as i32 - 100).abs() <= 3, "{p:?}");
    }

    #[test]
    fn la_vista_previa_limita_el_lado_largo_a_max_edge() {
        let dir = CarpetaDeEdicion::nueva("preview-max");
        let ruta = dir.png("foto.png", 80, 40, [90, 90, 90]);
        set_edits_impl(
            &test_db(),
            ruta.clone(),
            edicion_de_prueba(),
            EditSettings::default(),
        )
        .unwrap();

        let img =
            imagen_del_data_uri(&render_edited_preview_impl(&test_db(), &ruta, Some(20)).unwrap());

        assert_eq!(img.width().max(img.height()), 20);
        // Conserva la proporción: rotada 40×80 → 10×20.
        assert_eq!((img.width(), img.height()), (10, 20));
    }

    #[test]
    fn la_vista_previa_no_agranda_si_cabe_en_max_edge() {
        let dir = CarpetaDeEdicion::nueva("preview-chica");
        let ruta = dir.png("foto.png", 16, 8, [90, 90, 90]);
        let img =
            imagen_del_data_uri(&render_edited_preview_impl(&test_db(), &ruta, Some(500)).unwrap());
        assert_eq!((img.width(), img.height()), (16, 8));
        // max_edge 0 se ignora.
        let img =
            imagen_del_data_uri(&render_edited_preview_impl(&test_db(), &ruta, Some(0)).unwrap());
        assert_eq!((img.width(), img.height()), (16, 8));
    }

    #[test]
    fn la_vista_previa_de_un_archivo_inexistente_da_error() {
        let dir = CarpetaDeEdicion::nueva("preview-falta");
        assert!(render_edited_preview_impl(&test_db(), &dir.ruta("falta.png"), None).is_err());
    }

    #[test]
    fn la_vista_previa_verificada_devuelve_lo_mismo_que_su_cuerpo() {
        // El comando usa la base global (la del usuario), que una prueba no debe
        // tocar; se prueba la capa verificada con una base en memoria.
        let dir = CarpetaDeEdicion::nueva("preview-async");
        let ruta = dir.png("foto.png", 12, 12, [50, 60, 70]);
        set_edits_impl(
            &test_db(),
            ruta.clone(),
            edicion_de_prueba(),
            EditSettings::default(),
        )
        .unwrap();
        let db = Database::in_memory().unwrap();
        sembrar(&db, &ruta, "2024-01-01 10:00:00", 0);

        let esperado = render_edited_preview_impl(&test_db(), &ruta, Some(8)).unwrap();
        let verificado = render_edited_preview_checked_impl(&db, &ruta, Some(8));

        assert_eq!(verificado, Ok(esperado));
    }

    // ── Identidad del archivo (#112): una foto nueva no hereda el sidecar de otra ──

    /// La identidad de una foto que NO es la que está en disco: la de la foto
    /// borrada cuyo `.xmp` quedó huérfano.
    fn identidad_de_otra_foto() -> xmp::FileIdentity {
        xmp::FileIdentity { mtime: 1, size: 1 }
    }

    /// Deja junto a `ruta` el sidecar de una foto anterior (identidad distinta) con
    /// puntaje, etiquetas y la edición ajena.
    fn sembrar_sidecar_ajeno(ruta: &str) {
        let viejo = xmp::XmpMetadata {
            rating: Some(5),
            tags: vec!["Vieja".to_string()],
            develop: Some(edicion_ajena()),
            identity: Some(identidad_de_otra_foto()),
            ..xmp::XmpMetadata::default()
        };
        xmp::write_sidecar(Path::new(ruta), &viejo).unwrap();
    }

    #[test]
    fn get_edits_ignora_las_ediciones_de_un_sidecar_de_otra_foto() {
        let dir = CarpetaDeEdicion::nueva("get-ajeno");
        let ruta = dir.png("foto.png", 8, 6, [10, 20, 30]);
        sembrar_sidecar_ajeno(&ruta);

        assert_eq!(
            get_edits_con(&test_db(), &ruta),
            Ok(EditSettings::default())
        );
    }

    #[test]
    fn get_edits_aplica_las_ediciones_de_un_sidecar_con_la_identidad_que_coincide() {
        let dir = CarpetaDeEdicion::nueva("get-propio");
        let ruta = dir.png("foto.png", 8, 6, [10, 20, 30]);
        let propio = xmp::XmpMetadata {
            develop: Some(edicion_ajena()),
            identity: xmp::FileIdentity::of(Path::new(&ruta)),
            ..xmp::XmpMetadata::default()
        };
        xmp::write_sidecar(Path::new(&ruta), &propio).unwrap();

        assert_eq!(
            get_edits_con(&test_db(), &ruta),
            Ok(edicion_ajena().normalize())
        );
    }

    #[test]
    fn get_edits_conserva_las_ediciones_de_un_sidecar_viejo_sin_identidad() {
        let dir = CarpetaDeEdicion::nueva("get-legacy");
        let ruta = dir.png("foto.png", 8, 6, [10, 20, 30]);
        let legacy = xmp::XmpMetadata {
            develop: Some(edicion_ajena()),
            identity: None,
            ..xmp::XmpMetadata::default()
        };
        xmp::write_sidecar(Path::new(&ruta), &legacy).unwrap();

        assert_eq!(
            get_edits_con(&test_db(), &ruta),
            Ok(edicion_ajena().normalize())
        );
    }

    #[test]
    fn la_vista_previa_editada_ignora_el_sidecar_de_otra_foto() {
        let dir = CarpetaDeEdicion::nueva("preview-ajeno");
        let ruta = dir.png("foto.png", 40, 20, [200, 200, 200]);
        let girada = xmp::XmpMetadata {
            develop: Some(EditSettings {
                rotation: 90,
                ..EditSettings::default()
            }),
            identity: Some(identidad_de_otra_foto()),
            ..xmp::XmpMetadata::default()
        };
        xmp::write_sidecar(Path::new(&ruta), &girada).unwrap();

        let img =
            imagen_del_data_uri(&render_edited_preview_impl(&test_db(), &ruta, None).unwrap());

        // Sin la rotación ajena, 40×20 queda 40×20 (rotada sería 20×40).
        assert_eq!((img.width(), img.height()), (40, 20));
    }

    #[test]
    fn la_vista_previa_editada_aplica_el_sidecar_propio_con_identidad() {
        let dir = CarpetaDeEdicion::nueva("preview-propio");
        let ruta = dir.png("foto.png", 40, 20, [200, 200, 200]);
        let girada = xmp::XmpMetadata {
            develop: Some(EditSettings {
                rotation: 90,
                ..EditSettings::default()
            }),
            identity: xmp::FileIdentity::of(Path::new(&ruta)),
            ..xmp::XmpMetadata::default()
        };
        xmp::write_sidecar(Path::new(&ruta), &girada).unwrap();

        let img =
            imagen_del_data_uri(&render_edited_preview_impl(&test_db(), &ruta, None).unwrap());

        assert_eq!((img.width(), img.height()), (20, 40));
    }

    #[test]
    fn set_edits_estampa_la_identidad_del_archivo_y_la_relectura_es_propia() {
        let dir = CarpetaDeEdicion::nueva("set-edits-estampa");
        let ruta = dir.png("foto.png", 8, 6, [10, 20, 30]);

        set_edits_impl(
            &test_db(),
            ruta.clone(),
            edicion_de_prueba(),
            EditSettings::default(),
        )
        .unwrap();

        let meta = xmp::read_sidecar(Path::new(&ruta)).unwrap();
        assert_eq!(meta.identity, xmp::FileIdentity::of(Path::new(&ruta)));
        assert!(meta.identity.is_some());
        assert!(matches!(
            xmp::read_sidecar_owned_now(Path::new(&ruta)).unwrap(),
            xmp::SidecarRead::Owned(_)
        ));
    }

    #[test]
    fn el_commit_estampa_la_identidad_en_el_puntaje_y_en_las_etiquetas() {
        let dir = DirTemporal::nuevo("estampa");
        let img = dir.imagen();
        std::fs::write(&img, b"pixeles").unwrap();

        commit_sidecar_edit(&test_db(), &img, SidecarEdit::Rating(Some(3)), || Ok(())).unwrap();
        let tras_puntaje = xmp::read_sidecar(&img).unwrap();
        assert_eq!(tras_puntaje.identity, xmp::FileIdentity::of(&img));
        assert!(tras_puntaje.identity.is_some());

        commit_sidecar_edit(
            &test_db(),
            &img,
            SidecarEdit::Tags(vec!["Mar".into()]),
            || Ok(()),
        )
        .unwrap();
        let tras_tags = xmp::read_sidecar(&img).unwrap();
        assert_eq!(tras_tags.identity, xmp::FileIdentity::of(&img));
        assert_eq!(
            tras_tags.rating,
            Some(3),
            "la edición propia conserva lo propio"
        );
        assert!(matches!(
            xmp::read_sidecar_owned_now(&img).unwrap(),
            xmp::SidecarRead::Owned(_)
        ));
    }

    #[test]
    fn una_foto_nueva_en_la_ruta_de_una_borrada_no_arrastra_el_arbol_del_sidecar_viejo() {
        let dir = DirTemporal::nuevo("ruta-reusada");
        let img = dir.imagen();
        std::fs::write(&img, b"la foto nueva").unwrap();
        sembrar_sidecar_ajeno(&img.to_string_lossy());

        commit_sidecar_edit(&test_db(), &img, SidecarEdit::Rating(Some(2)), || Ok(())).unwrap();

        let meta = xmp::read_sidecar(&img).unwrap();
        assert_eq!(meta.rating, Some(2));
        assert!(
            meta.tags.is_empty(),
            "heredó etiquetas viejas: {:?}",
            meta.tags
        );
        assert_eq!(meta.develop, None, "heredó ediciones viejas");
        assert_eq!(meta.identity, xmp::FileIdentity::of(&img));
        let crudo = std::fs::read_to_string(xmp::sidecar_path(&img)).unwrap();
        assert!(
            !crudo.contains("Vieja"),
            "quedó la etiqueta vieja:\n{crudo}"
        );
    }

    #[test]
    fn un_sidecar_viejo_sin_identidad_se_edita_conservando_su_arbol_y_se_estampa() {
        let dir = DirTemporal::nuevo("migracion");
        let img = dir.imagen();
        std::fs::write(&img, b"foto").unwrap();
        let legacy = xmp::XmpMetadata {
            rating: Some(1),
            tags: vec!["Playa".to_string()],
            identity: None,
            ..xmp::XmpMetadata::default()
        };
        xmp::write_sidecar(&img, &legacy).unwrap();

        commit_sidecar_edit(&test_db(), &img, SidecarEdit::Rating(Some(4)), || Ok(())).unwrap();

        let meta = xmp::read_sidecar(&img).unwrap();
        assert_eq!(meta.rating, Some(4));
        assert_eq!(
            meta.tags,
            vec!["Playa".to_string()],
            "se perdieron tags legacy"
        );
        assert_eq!(meta.identity, xmp::FileIdentity::of(&img));
    }

    #[test]
    fn el_commit_conserva_el_arbol_cuando_la_identidad_coincide() {
        let dir = DirTemporal::nuevo("misma-foto");
        let img = dir.imagen();
        std::fs::write(&img, b"foto").unwrap();
        let propio = xmp::XmpMetadata {
            rating: Some(1),
            tags: vec!["Playa".to_string()],
            identity: xmp::FileIdentity::of(&img),
            ..xmp::XmpMetadata::default()
        };
        xmp::write_sidecar(&img, &propio).unwrap();

        commit_sidecar_edit(&test_db(), &img, SidecarEdit::Rating(Some(5)), || Ok(())).unwrap();

        let meta = xmp::read_sidecar(&img).unwrap();
        assert_eq!(meta.rating, Some(5));
        assert_eq!(meta.tags, vec!["Playa".to_string()]);
    }

    #[test]
    fn set_edits_sobre_una_ruta_reusada_parte_de_cero_y_no_da_falso_conflicto() {
        let dir = CarpetaDeEdicion::nueva("set-edits-reusada");
        let ruta = dir.png("foto.png", 8, 6, [10, 20, 30]);
        sembrar_sidecar_ajeno(&ruta);

        // El editor de la foto nueva parte de lo neutro (get_edits ignoró lo ajeno):
        // guardar no debe chocar contra las ediciones de la foto vieja.
        let res = set_edits_impl(
            &test_db(),
            ruta.clone(),
            edicion_de_prueba(),
            EditSettings::default(),
        );

        assert_eq!(res, Ok(edicion_de_prueba().normalize()));
        let meta = xmp::read_sidecar(Path::new(&ruta)).unwrap();
        assert_eq!(meta.develop, Some(edicion_de_prueba().normalize()));
        assert_eq!(meta.rating, None);
        assert!(meta.tags.is_empty());
    }

    #[test]
    fn el_export_de_fecha_a_una_foto_nueva_no_arrastra_el_sidecar_viejo() {
        let dir = carpeta_temporal("export-fecha-reusada");
        let imagen = dir.join("a.jpg");
        std::fs::write(&imagen, b"foto nueva").unwrap();
        let ruta = imagen.to_string_lossy().to_string();
        sembrar_sidecar_ajeno(&ruta);
        let db = Database::in_memory().unwrap();
        db.insert_or_update_media(&foto_con_fecha(&ruta, "2024-03-15 10:00:00"))
            .unwrap();

        export_capture_date_to_sidecar(&db, &imagen).unwrap();

        let meta = xmp::read_sidecar(&imagen).unwrap();
        assert_eq!(meta.capture_date.as_deref(), Some("2024-03-15T10:00:00"));
        assert_eq!(meta.rating, None);
        assert!(meta.tags.is_empty());
        assert_eq!(meta.identity, xmp::FileIdentity::of(&imagen));
        let _ = std::fs::remove_dir_all(&dir);
    }
    // ── Pertenencia del sidecar contra la fila (#112, ronda 2): edición in situ ──

    /// Indexa con el escaneo real las fotos de `fotos` (las miniaturas van aparte, para
    /// que el recorrido no las tome por fotos).
    fn escanear(db: &Database, fotos: &CarpetaDeEdicion, miniaturas: &CarpetaDeEdicion) {
        let progreso = crate::indexer::scanner::scan_paths(
            db,
            std::slice::from_ref(&fotos.0),
            Some(&miniaturas.0),
            |_| {},
        )
        .unwrap();
        assert_eq!(progreso.errors, 0, "el escaneo no debe fallar");
    }

    /// Simula una edición in situ externa: reescribe los bytes de la foto con otras
    /// dimensiones y otro color, de modo que cambian `mtime` y `size`. Devuelve la
    /// identidad nueva, ya comprobada distinta de la anterior.
    fn editar_in_situ(fotos: &CarpetaDeEdicion, nombre: &str) -> xmp::FileIdentity {
        let ruta = fotos.ruta(nombre);
        let antes = xmp::FileIdentity::of(Path::new(&ruta)).unwrap();
        image::RgbImage::from_pixel(17, 13, image::Rgb([200, 40, 90]))
            .save(&ruta)
            .unwrap();
        let despues = xmp::FileIdentity::of(Path::new(&ruta)).unwrap();
        assert_ne!(
            antes, despues,
            "la edición in situ tiene que cambiar la identidad"
        );
        despues
    }

    #[test]
    fn guardar_ediciones_tras_una_edicion_in_situ_no_pierde_puntaje_etiquetas_ni_nota() {
        let fotos = CarpetaDeEdicion::nueva("insitu-fotos");
        let miniaturas = CarpetaDeEdicion::nueva("insitu-minis");
        let ruta = fotos.png("foto.png", 8, 6, [10, 20, 30]);
        let db = test_db();
        escanear(&db, &fotos, &miniaturas);

        // La galería puntúa, etiqueta y anota: sidecar con la identidad vieja y fila
        // con el sidecar reconocido como propio.
        let path = Path::new(&ruta);
        commit_sidecar_edit(&db, path, SidecarEdit::Rating(Some(5)), || {
            db.set_rating(&ruta, Some(5)).map_err(|e| e.to_string())
        })
        .unwrap();
        commit_sidecar_edit(&db, path, SidecarEdit::Tags(vec!["Mar".into()]), || {
            db.set_tags(&ruta, &["Mar".to_string()])
                .map_err(|e| e.to_string())
        })
        .unwrap();
        set_description_impl(&db, &ruta, Some("Atardecer".into())).unwrap();

        // Otra aplicación edita la foto in situ y recién después se guarda un revelado.
        editar_in_situ(&fotos, "foto.png");
        set_edits_impl(
            &db,
            ruta.clone(),
            edicion_de_prueba(),
            EditSettings::default(),
        )
        .unwrap();

        // El escaneo siguiente trata al sidecar como autoritativo: si el guardado
        // hubiera descartado el árbol, acá se vaciaría la metadata de la fila.
        escanear(&db, &fotos, &miniaturas);

        let fila = db.get_by_path(&ruta).unwrap().unwrap();
        assert_eq!(fila.rating, Some(5), "el puntaje sobrevive");
        assert_eq!(
            fila.tags,
            vec!["Mar".to_string()],
            "las etiquetas sobreviven"
        );
        assert_eq!(fila.description.as_deref(), Some("Atardecer"));
        // Y el revelado quedó guardado y se lee como propio.
        assert_eq!(
            get_edits_con(&db, &ruta).unwrap(),
            edicion_de_prueba().normalize()
        );
        let meta = xmp::read_sidecar(path).unwrap();
        assert_eq!(meta.rating, Some(5));
    }

    #[test]
    fn un_guardado_concurrente_sigue_dando_conflicto_tras_un_cambio_in_situ() {
        let fotos = CarpetaDeEdicion::nueva("conflicto-insitu-fotos");
        let miniaturas = CarpetaDeEdicion::nueva("conflicto-insitu-minis");
        let ruta = fotos.png("foto.png", 8, 6, [10, 20, 30]);
        let db = test_db();
        escanear(&db, &fotos, &miniaturas);

        // El editor 2 guardó un revelado no neutro (sidecar con la identidad vieja).
        set_edits_impl(&db, ruta.clone(), edicion_ajena(), EditSettings::default()).unwrap();
        // La foto cambia in situ antes de que el editor 1 guarde.
        editar_in_situ(&fotos, "foto.png");

        // El editor 1 cargó una baseline neutra: tiene que ver el conflicto y no pisar.
        let res = set_edits_impl(
            &db,
            ruta.clone(),
            edicion_de_prueba(),
            EditSettings::default(),
        );

        assert_eq!(res, Err(EDITS_CONFLICT_MSG.to_string()));
        // El sidecar del editor 2 sigue intacto en disco (aunque su `vsk:FileId` viejo lo
        // haga ajeno al lector hasta que el escaneo lo re-selle: ventana documentada).
        let en_disco = xmp::read_sidecar(Path::new(&ruta)).unwrap();
        assert_eq!(en_disco.develop, Some(edicion_ajena().normalize()));
    }

    // ── Modelo convergente (#112, ronda 4): re-sellado y pertenencia por la fila ──

    /// Indexa una foto, le guarda puntaje, etiqueta, nota y revelado desde la galería
    /// (sidecar estampado con la identidad de entonces) y devuelve las carpetas vivas.
    fn foto_guardada_desde_la_galeria(
        nombre: &str,
    ) -> (Database, CarpetaDeEdicion, CarpetaDeEdicion, String) {
        let fotos = CarpetaDeEdicion::nueva(&format!("{nombre}-fotos"));
        let miniaturas = CarpetaDeEdicion::nueva(&format!("{nombre}-minis"));
        let ruta = fotos.png("foto.png", 8, 6, [10, 20, 30]);
        let db = test_db();
        escanear(&db, &fotos, &miniaturas);
        let path = Path::new(&ruta);
        commit_sidecar_edit(&db, path, SidecarEdit::Rating(Some(5)), || {
            db.set_rating(&ruta, Some(5)).map_err(|e| e.to_string())
        })
        .unwrap();
        commit_sidecar_edit(&db, path, SidecarEdit::Tags(vec!["Mar".into()]), || {
            db.set_tags(&ruta, &["Mar".to_string()])
                .map_err(|e| e.to_string())
        })
        .unwrap();
        set_edits_impl(
            &db,
            ruta.clone(),
            edicion_de_prueba(),
            EditSettings::default(),
        )
        .unwrap();
        (db, fotos, miniaturas, ruta)
    }

    #[test]
    fn una_foto_nueva_en_una_ruta_reusada_no_hereda_el_arbol_ajeno_al_guardar() {
        let fotos = CarpetaDeEdicion::nueva("reusada-guardar-fotos");
        let miniaturas = CarpetaDeEdicion::nueva("reusada-guardar-minis");
        let ruta = fotos.png("foto.png", 8, 6, [10, 20, 30]);
        // Quedó el `.xmp` de la foto borrada (puntaje, etiqueta y revelado de otra).
        sembrar_sidecar_ajeno(&ruta);
        let db = test_db();
        escanear(&db, &fotos, &miniaturas);
        assert_eq!(db.get_by_path(&ruta).unwrap().unwrap().rating, None);

        // Primer guardado de la foto nueva, ya con fila.
        commit_sidecar_edit(&db, Path::new(&ruta), SidecarEdit::Rating(Some(2)), || {
            db.set_rating(&ruta, Some(2)).map_err(|e| e.to_string())
        })
        .unwrap();

        let meta = xmp::read_sidecar(Path::new(&ruta)).unwrap();
        assert_eq!(meta.rating, Some(2));
        assert!(meta.tags.is_empty(), "no hereda las etiquetas ajenas");
        assert_eq!(meta.develop, None, "no hereda el revelado ajeno");
        assert_eq!(meta.identity, xmp::FileIdentity::of(Path::new(&ruta)));
    }

    #[test]
    fn guardar_tras_una_edicion_in_situ_conserva_el_arbol_y_lo_resella() {
        let (db, fotos, miniaturas, ruta) = foto_guardada_desde_la_galeria("insitu-guardar");
        let vieja = xmp::FileIdentity::of(Path::new(&ruta));
        let nueva = editar_in_situ(&fotos, "foto.png");

        // Sin escaneo de por medio: la fila todavía registra la identidad vieja.
        commit_sidecar_edit(&db, Path::new(&ruta), SidecarEdit::Rating(Some(4)), || {
            db.set_rating(&ruta, Some(4)).map_err(|e| e.to_string())
        })
        .unwrap();

        let meta = xmp::read_sidecar(Path::new(&ruta)).unwrap();
        assert_eq!(meta.rating, Some(4));
        assert_eq!(
            meta.tags,
            vec!["Mar".to_string()],
            "las etiquetas sobreviven"
        );
        assert_eq!(meta.develop, Some(edicion_de_prueba().normalize()));
        assert_eq!(
            meta.identity, vieja,
            "el guardado estampa la identidad que la fila gobierna, no la del archivo vivo"
        );
        assert_eq!(
            get_edits_con(&db, &ruta).unwrap(),
            edicion_de_prueba().normalize()
        );

        // El escaneo converge fila y sidecar al archivo vivo sin perder el árbol.
        escanear(&db, &fotos, &miniaturas);
        let meta = xmp::read_sidecar(Path::new(&ruta)).unwrap();
        assert_eq!(meta.identity, Some(nueva));
        assert_eq!(meta.rating, Some(4));
        assert_eq!(
            get_edits_con(&db, &ruta).unwrap(),
            edicion_de_prueba().normalize()
        );
    }

    #[test]
    fn dos_guardados_seguidos_tras_una_edicion_in_situ_conservan_el_arbol() {
        let (db, fotos, miniaturas, ruta) = foto_guardada_desde_la_galeria("insitu-doble");
        let nueva = editar_in_situ(&fotos, "foto.png");

        // Sin escaneo de por medio: el segundo guardado ve el sidecar que dejó el primero.
        commit_sidecar_edit(&db, Path::new(&ruta), SidecarEdit::Rating(Some(4)), || {
            db.set_rating(&ruta, Some(4)).map_err(|e| e.to_string())
        })
        .unwrap();
        commit_sidecar_edit(
            &db,
            Path::new(&ruta),
            SidecarEdit::Tags(vec!["Mar".into(), "Sol".into()]),
            || {
                db.set_tags(&ruta, &["Mar".to_string(), "Sol".to_string()])
                    .map_err(|e| e.to_string())
            },
        )
        .unwrap();

        let meta = xmp::read_sidecar(Path::new(&ruta)).unwrap();
        assert_eq!(meta.rating, Some(4), "el puntaje del primer guardado sigue");
        assert_eq!(meta.tags, vec!["Mar".to_string(), "Sol".to_string()]);
        assert_eq!(
            meta.develop,
            Some(edicion_de_prueba().normalize()),
            "el revelado sobrevive a los dos guardados"
        );
        // Tras el escaneo el sidecar converge al archivo vivo y el árbol sigue entero.
        escanear(&db, &fotos, &miniaturas);
        let meta = xmp::read_sidecar(Path::new(&ruta)).unwrap();
        assert_eq!(meta.identity, Some(nueva));
        assert_eq!(meta.rating, Some(4));
        assert_eq!(meta.develop, Some(edicion_de_prueba().normalize()));
    }

    #[test]
    fn get_edits_en_la_ventana_de_edicion_in_situ_devuelve_las_ediciones_guardadas() {
        let (db, fotos, _minis, ruta) = foto_guardada_desde_la_galeria("insitu-get-edits");
        editar_in_situ(&fotos, "foto.png");

        // Sin escaneo: el sidecar lleva la identidad de la fila (vieja), el archivo ya no.
        assert_eq!(
            get_edits_con(&db, &ruta).unwrap(),
            edicion_de_prueba().normalize(),
            "no devuelve lo neutro: el lector usa la identidad de la fila, como el escritor"
        );
    }

    #[test]
    fn la_vista_previa_en_la_ventana_de_edicion_in_situ_aplica_las_ediciones_guardadas() {
        let (db, fotos, _minis, ruta) = foto_guardada_desde_la_galeria("insitu-preview");
        editar_in_situ(&fotos, "foto.png");

        let img = imagen_del_data_uri(&render_edited_preview_impl(&db, &ruta, None).unwrap());

        // El original editado mide 17x13; con la rotación de 90 guardada queda 13x17.
        assert_eq!(
            (img.width(), img.height()),
            (13, 17),
            "no muestra el original sin las ediciones"
        );
    }

    #[test]
    fn la_papelera_y_restaurar_una_foto_editada_in_situ_conserva_sus_ediciones() {
        let (db, fotos, miniaturas, ruta) = foto_guardada_desde_la_galeria("papelera");
        editar_in_situ(&fotos, "foto.png");
        // El escaneo reprocesa la foto rastreada y re-sella su sidecar.
        escanear(&db, &fotos, &miniaturas);
        // La papelera sólo saca la fila del índice (el `.xmp` se queda junto a la foto);
        // al restaurar vuelve el mismo archivo, que el escaneo da de alta con fila nueva.
        db.remove_by_path(&ruta).unwrap();
        escanear(&db, &fotos, &miniaturas);

        let fila = db.get_by_path(&ruta).unwrap().unwrap();
        assert_eq!(fila.rating, Some(5), "el puntaje sobrevive a la papelera");
        assert_eq!(fila.tags, vec!["Mar".to_string()]);
        assert_eq!(
            get_edits_con(&db, &ruta).unwrap(),
            edicion_de_prueba().normalize()
        );
    }

    #[test]
    fn limpiar_la_cache_no_pierde_lo_reconstruible_de_una_foto_editada_in_situ() {
        let (db, fotos, miniaturas, ruta) = foto_guardada_desde_la_galeria("limpiar-cache");
        editar_in_situ(&fotos, "foto.png");
        escanear(&db, &fotos, &miniaturas);

        db.clear_unpinned().unwrap();
        escanear(&db, &fotos, &miniaturas);

        let fila = db.get_by_path(&ruta).unwrap().unwrap();
        assert_eq!(
            fila.rating,
            Some(5),
            "el reescaneo lo reconstruye del `.xmp`"
        );
        assert_eq!(fila.tags, vec!["Mar".to_string()]);
        assert_eq!(
            get_edits_con(&db, &ruta).unwrap(),
            edicion_de_prueba().normalize()
        );
    }

    #[test]
    fn un_segundo_escaneo_no_adopta_el_xmp_ajeno_de_una_ruta_reusada() {
        let fotos = CarpetaDeEdicion::nueva("reusada-escaneo-fotos");
        let miniaturas = CarpetaDeEdicion::nueva("reusada-escaneo-minis");
        let ruta = fotos.png("foto.png", 8, 6, [10, 20, 30]);
        sembrar_sidecar_ajeno(&ruta);
        let antes = xmp::read_sidecar_raw(Path::new(&ruta)).unwrap();
        let db = test_db();
        escanear(&db, &fotos, &miniaturas);

        // La foto nueva se edita in situ y el escaneo la reprocesa estando ya rastreada.
        editar_in_situ(&fotos, "foto.png");
        escanear(&db, &fotos, &miniaturas);

        let fila = db.get_by_path(&ruta).unwrap().unwrap();
        assert_eq!(fila.rating, None, "no adopta el puntaje ajeno");
        assert!(fila.tags.is_empty());
        assert_eq!(
            xmp::read_sidecar_raw(Path::new(&ruta)).unwrap(),
            antes,
            "el escaneo no re-sella ni toca el `.xmp` de otra foto"
        );
    }

    #[test]
    fn una_fila_sin_firma_registrada_cae_al_comportamiento_previo_y_descarta_tras_un_cambio_in_situ(
    ) {
        // Limitación aceptada: sin identidad registrada (fila vieja, `mtime` NULL) no se
        // puede saber si el sidecar es de esta foto, y se compara contra el archivo.
        let fotos = CarpetaDeEdicion::nueva("sin-firma");
        let ruta = fotos.png("foto.png", 8, 6, [10, 20, 30]);
        let db = test_db();
        db.insert_or_update_media(&item(&ruta, "2024-03-15 10:00:00"))
            .unwrap();
        let path = Path::new(&ruta);
        commit_sidecar_edit(&db, path, SidecarEdit::Rating(Some(5)), || Ok(())).unwrap();
        editar_in_situ(&fotos, "foto.png");

        commit_sidecar_edit(&db, path, SidecarEdit::Tags(vec!["Mar".into()]), || Ok(())).unwrap();

        let meta = xmp::read_sidecar(path).unwrap();
        assert_eq!(meta.rating, None, "el árbol previo se descartó");
        assert_eq!(meta.tags, vec!["Mar".to_string()]);
    }
}
