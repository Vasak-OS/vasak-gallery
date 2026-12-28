use crate::indexer::gps::Coordinates;
use crate::indexer::phash;
use rusqlite::functions::FunctionFlags;
use rusqlite::{
    params, params_from_iter, Connection, OptionalExtension, Result as SqliteResult, Row,
};
use serde::{Deserialize, Serialize};
use std::sync::Mutex;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MediaItem {
    pub id: i64,
    pub original_path: String,
    pub thumbnail_path: String,
    pub media_type: String,
    pub created_at: String,
    pub file_size: i64,
    /// Puntaje 0–5 del sidecar XMP; `None` si la imagen no tiene puntaje. Los
    /// `#[serde(default)]` permiten deserializar un `MediaItem` viejo sin estos
    /// campos sin que falle.
    #[serde(default)]
    pub rating: Option<u8>,
    /// Etiquetas planas del sidecar XMP.
    #[serde(default)]
    pub tags: Vec<String>,
    /// La descripción o nota libre del sidecar XMP (`dc:description`); `None` si
    /// la imagen no tiene nota. Se cachea en el índice para mostrarla sin abrir
    /// el archivo y para que la búsqueda unificada la mire.
    #[serde(default)]
    pub description: Option<String>,
    /// Precisión de la fecha de captura cuando se corrigió a mano: `"full"`,
    /// `"month"` o `"year"`. `None` cuando la fecha la derivó el escaneo del EXIF
    /// o del mtime (sin corregir). Un valor presente también marca la fecha como
    /// **fijada**: el escaneo no vuelve a pisar `created_at` (ver el upsert).
    #[serde(default)]
    pub date_precision: Option<String>,
}

/// Lo que la barra de búsqueda pide filtrar sobre el índice, todo opcional: un
/// campo vacío no filtra. Se arma en el front (los nombres llegan en camelCase)
/// y se resuelve en una sola consulta SQL, sin reescanear el disco.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MediaFilter {
    /// Subcadena del nombre del archivo (el último tramo de la ruta).
    pub query: Option<String>,
    /// `image` o `video`.
    pub media_type: Option<String>,
    /// Subcadena de la carpeta de origen (el directorio de la ruta).
    pub folder: Option<String>,
    /// Desde esta fecha, inclusive (`YYYY-MM-DD`).
    pub date_from: Option<String>,
    /// Hasta esta fecha, inclusive (`YYYY-MM-DD`).
    pub date_to: Option<String>,
    /// Una etiqueta jerárquica: trae la imagen si tiene esa etiqueta o alguna
    /// descendiente (`"viaje"` incluye `"viaje|japón|tokio"`). Se resuelve en
    /// Rust tras la consulta, no en SQL, porque las etiquetas viven como JSON en
    /// la columna `tags` y SQLite no indexa su contenido.
    pub tags: Option<String>,
}

/// La carpeta de origen sale del `original_path` en SQL, sin tocar el esquema.
/// `rtrim(p, replace(p, '/', ''))` recorta del final todo lo que no es una
/// barra: lo que queda es el directorio con su barra final (la carpeta). El
/// nombre del archivo, en cambio, lo mira la búsqueda unificada en Rust
/// ([`basename`]), junto con la descripción y las etiquetas.
const SQL_DIR: &str = "rtrim(original_path, replace(original_path, '/', ''))";

/// Serializa los tags a JSON para guardarlos en la columna `tags`. Una lista
/// vacía se guarda como `NULL` (no como `[]`): así, en el `COALESCE` del upsert,
/// un reindexado sin tags conserva los que ya estaban en vez de borrarlos.
fn tags_to_json(tags: &[String]) -> Option<String> {
    if tags.is_empty() {
        None
    } else {
        serde_json::to_string(tags).ok()
    }
}

/// Normaliza una descripción para la columna `description`: una nota vacía o en
/// blanco se guarda como `NULL`, no como cadena vacía. Así, en el `COALESCE` del
/// upsert, un reindexado sin nota conserva la que ya estaba en vez de borrarla
/// (el borrado autoritativo pasa por `set_description`, igual que con los tags).
fn description_to_db(description: &Option<String>) -> Option<String> {
    description
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

/// Un campo del filtro, ya recortado y sólo si trae algo: un espacio en blanco
/// no es un filtro.
fn non_empty(value: &Option<String>) -> Option<&str> {
    value.as_deref().map(str::trim).filter(|s| !s.is_empty())
}

/// Escapa lo que en `LIKE` es un comodín, para que la subcadena se busque
/// literal. Sin esto, buscar `IMG_0001` traería cualquier cosa —el `_` matchea
/// un carácter— y `%` traería todo. Se usa junto con `ESCAPE '\'`; la barra se
/// escapa primero para no volver a escapar las que agregan los otros reemplazos.
fn escape_like(value: &str) -> String {
    value
        .replace('\\', "\\\\")
        .replace('%', "\\%")
        .replace('_', "\\_")
}

/// El nombre del archivo: el último tramo de la ruta, lo que va tras la última
/// barra. `"/fotos/viaje/a.jpg"` → `"a.jpg"`; una ruta sin barra es su propio
/// nombre. Equivale al viejo `SQL_BASENAME`, ahora en Rust para que la búsqueda
/// unificada compare el nombre con las mismas reglas que la descripción y las
/// etiquetas.
fn basename(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

/// La búsqueda unificada de texto: el ítem entra si la aguja —ya en minúsculas—
/// aparece en el nombre del archivo, en la descripción o en alguna de sus
/// etiquetas. La comparación es por subcadena sobre el texto en minúsculas
/// Unicode (`to_lowercase`, la misma regla que `ulower` da en SQL), y toma
/// `%`/`_` como caracteres normales, no como comodines.
///
/// Cada etiqueta se compara tal cual **y** en su forma canónica
/// ([`normalize_tag_path`]): el autocompletado ofrece la grafía canónica
/// (`"viaje|japón"`) que da [`Database::tag_counts`], y una foto con la grafía
/// vieja que el escaneo importa (`"viaje | japón"`, con espacios) sólo coincide
/// con esa aguja al normalizarla. La comparación cruda se conserva para que el
/// texto libre siga encontrando («japón» sigue cayendo dentro de `"viaje | japón"`).
fn media_matches_text(item: &MediaItem, needle: &str) -> bool {
    if basename(&item.original_path)
        .to_lowercase()
        .contains(needle)
    {
        return true;
    }
    if item
        .description
        .as_deref()
        .is_some_and(|desc| desc.to_lowercase().contains(needle))
    {
        return true;
    }
    item.tags.iter().any(|tag| {
        tag.to_lowercase().contains(needle)
            || crate::indexer::tag_tree::normalize_tag_path(tag)
                .is_some_and(|canonical| canonical.to_lowercase().contains(needle))
    })
}

/// Ordena y recorta las etiquetas candidatas para el autocompletado del campo de
/// búsqueda. Recibe los conteos (etiqueta canónica → en cuántas imágenes
/// aparece, tal como los da [`Database::tag_counts`]), el prefijo escrito y el
/// tope de resultados; devuelve las etiquetas que coinciden, de la más relevante
/// a la menos.
///
/// El prefijo se compara en minúsculas Unicode (`to_lowercase`). En blanco
/// ofrece las más usadas, sin filtrar. El orden combina qué tan bien coincide
/// con qué tan usada está:
///
/// 1. La **hoja** empieza con el prefijo (`tok` → `…|tokio`): es lo que la gente
///    nombra, así que va primero.
/// 2. Algún **tramo** empieza con el prefijo (`jap` → `viaje|japón|…`).
/// 3. El prefijo aparece en cualquier lugar de la ruta.
///
/// Dentro de cada nivel, primero la más usada; a igualdad, alfabético, para que
/// el resultado sea estable entre llamadas.
fn rank_tag_suggestions(counts: &[(String, usize)], prefix: &str, limit: usize) -> Vec<String> {
    use crate::indexer::tag_tree::{tag_leaf, tag_segments};
    let needle = prefix.trim().to_lowercase();

    let rank_of = |path: &str| -> Option<u8> {
        if needle.is_empty() {
            return Some(0);
        }
        let lower = path.to_lowercase();
        if tag_leaf(&lower).starts_with(&needle) {
            Some(0)
        } else if tag_segments(&lower).iter().any(|s| s.starts_with(&needle)) {
            Some(1)
        } else if lower.contains(&needle) {
            Some(2)
        } else {
            None
        }
    };

    let mut scored: Vec<(u8, usize, &str)> = counts
        .iter()
        .filter_map(|(path, count)| rank_of(path).map(|rank| (rank, *count, path.as_str())))
        .collect();

    // Rango asc, luego conteo desc, luego alfabético asc.
    scored.sort_by(|a, b| a.0.cmp(&b.0).then(b.1.cmp(&a.1)).then_with(|| a.2.cmp(b.2)));

    scored
        .into_iter()
        .take(limit)
        .map(|(_, _, path)| path.to_string())
        .collect()
}

/// Las columnas, en el orden que esperan `row_to_item` y todas las consultas.
/// Centralizarlo evita que un `SELECT` quede desalineado con el mapeo de filas.
const MEDIA_COLUMNS: &str =
    "id, original_path, thumbnail_path, media_type, created_at, file_size, rating, tags, date_precision, description";

/// Las mismas columnas que `MEDIA_COLUMNS`, en el mismo orden, pero calificadas
/// con el alias `m` de `media_items`: las usa el `JOIN` que trae los ítems de un
/// álbum, donde un `id` suelto sería ambiguo con `album_items`.
const MEDIA_COLUMNS_M: &str =
    "m.id, m.original_path, m.thumbnail_path, m.media_type, m.created_at, m.file_size, m.rating, m.tags, m.date_precision, m.description";

fn row_to_item(row: &Row) -> SqliteResult<MediaItem> {
    // `rating` se guarda como INTEGER: se lee tolerante y sólo se acepta 0–5.
    let rating: Option<i64> = row.get(6)?;
    // `tags` se guarda como JSON (texto); `NULL` o JSON inválido es «sin tags».
    let tags_json: Option<String> = row.get(7)?;
    let tags = tags_json
        .and_then(|j| serde_json::from_str::<Vec<String>>(&j).ok())
        .unwrap_or_default();
    Ok(MediaItem {
        id: row.get(0)?,
        original_path: row.get(1)?,
        thumbnail_path: row.get(2)?,
        created_at: row.get(4)?,
        media_type: row.get(3)?,
        file_size: row.get(5)?,
        rating: rating
            .and_then(|r| u8::try_from(r).ok())
            .filter(|r| *r <= 5),
        tags,
        // `date_precision` es texto; `NULL` significa fecha derivada del escaneo.
        date_precision: row.get(8)?,
        // `description` es texto; `NULL` o vacío significa «sin nota».
        description: row.get(9)?,
    })
}

/// Una foto geolocalizada para el mapa: el `MediaItem` completo —así la vista
/// puede abrirlo en el visor como cualquier otra foto— más sus coordenadas en
/// grados decimales. El `flatten` deja la latitud y la longitud al lado de los
/// campos del ítem en el JSON, sin anidar.
#[derive(Debug, Clone, Serialize)]
pub struct GeolocatedItem {
    #[serde(flatten)]
    pub item: MediaItem,
    pub lat: f64,
    pub lon: f64,
}

/// Un álbum —una colección manual de fotos y videos— tal como lo ve la interfaz:
/// su `id`, su `name` y cuántos ítems tiene (`item_count`), para pintar la lista
/// de álbumes sin una segunda consulta por cada uno.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Album {
    pub id: i64,
    pub name: String,
    pub item_count: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PaginatedResult {
    pub items: Vec<MediaItem>,
    pub total: i64,
    pub page: i64,
    pub per_page: i64,
    pub total_pages: i64,
}

/// Todo lo que hace falta para dar de alta una entrada del índice en una sola
/// transacción: la fila y sus datos derivados ya calculados. Agrupa los
/// parámetros de [`Database::index_entry_atomic`] para no pasarlos sueltos.
///
/// La fecha de modificación y el tamaño viajan en `signature` —no en `item`— por
/// la misma razón que en `insert_or_update_media`: son la firma de frescura y
/// sólo deben avanzar como último paso, ya con todo lo derivado escrito.
pub struct IndexEntry<'a> {
    /// La fila a insertar o actualizar. Su `file_size` es el inicial de un alta
    /// nueva; al reindexar no se toca (lo avanza la firma).
    pub item: &'a MediaItem,
    /// Si el sidecar XMP se pudo leer: se aplican el puntaje y los tags del `item`
    /// de forma autoritativa, incluso vaciándolos. `false` —sin sidecar o
    /// ilegible— conserva lo que ya haya en la cache.
    pub apply_metadata: bool,
    /// `Some` para una imagen que se pudo leer —con coordenadas o sin ellas, lo
    /// que de paso la marca comprobada—; `None` para un video (no se toca el GPS).
    pub coords: Option<Option<Coordinates>>,
    /// El hash perceptual recién calculado: `Some` en una imagen, `None` en un
    /// video. Un hash no fiable limpia el anterior en vez de guardarse.
    pub phash: Option<u64>,
    /// La firma del archivo `(mtime, size)`, lo ÚLTIMO que escribe la transacción.
    pub signature: (i64, i64),
}

pub struct Database {
    conn: Mutex<Connection>,
}

impl Database {
    pub fn new() -> SqliteResult<Self> {
        let cache_dir = dirs::cache_dir()
            .ok_or_else(|| rusqlite::Error::QueryReturnedNoRows)?
            .join("vasak-gallery");

        std::fs::create_dir_all(&cache_dir).map_err(|_| rusqlite::Error::QueryReturnedNoRows)?;

        let db_path = cache_dir.join("gallery.db");
        Self::from_connection(Connection::open(db_path)?)
    }

    /// Una base en memoria, para las pruebas: la lógica de las consultas no
    /// depende de dónde viva el archivo.
    #[cfg(test)]
    pub fn in_memory() -> SqliteResult<Self> {
        Self::from_connection(Connection::open_in_memory()?)
    }

    /// Sólo para pruebas: ejecuta SQL crudo contra la base. Permite provocar un fallo
    /// de SQLite en un punto exacto (un trigger que aborta, una columna renombrada)
    /// desde otros módulos, que no ven la conexión privada.
    #[cfg(test)]
    pub(crate) fn execute_raw_for_test(&self, sql: &str) {
        self.conn.lock().unwrap().execute_batch(sql).unwrap();
    }

    fn from_connection(conn: Connection) -> SqliteResult<Self> {
        // `foreign_keys = ON` no persiste entre conexiones (SQLite lo arranca
        // apagado): se fija acá, al abrir, para que el `ON DELETE CASCADE` de la
        // membresía de álbumes se dispare de verdad —borrar una foto limpia sus
        // membresías, borrar un álbum se lleva las suyas— en vez de dejar filas
        // huérfanas que apuntan a un id que ya no está.
        conn.execute_batch(
            "PRAGMA journal_mode = WAL; PRAGMA synchronous = NORMAL; PRAGMA foreign_keys = ON;",
        )?;

        // `ulower`: minúsculas con reglas Unicode (las de Rust), que el `lower`
        // de SQLite sin ICU no hace —sólo ASCII—. Sin esto, una búsqueda por
        // nombre o carpeta con acentos no matchea, y la galería es en español.
        conn.create_scalar_function(
            "ulower",
            1,
            FunctionFlags::SQLITE_UTF8 | FunctionFlags::SQLITE_DETERMINISTIC,
            |ctx| Ok(ctx.get::<String>(0)?.to_lowercase()),
        )?;

        let db = Database {
            conn: Mutex::new(conn),
        };
        db.init_tables()?;
        Ok(db)
    }

    fn init_tables(&self) -> SqliteResult<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS media_items (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                original_path TEXT NOT NULL UNIQUE,
                thumbnail_path TEXT NOT NULL,
                media_type TEXT NOT NULL,
                created_at TEXT NOT NULL,
                file_size INTEGER NOT NULL,
                indexed_at DATETIME DEFAULT CURRENT_TIMESTAMP
            );

            CREATE INDEX IF NOT EXISTS idx_media_type ON media_items(media_type);
            CREATE INDEX IF NOT EXISTS idx_created_at ON media_items(created_at);
            CREATE INDEX IF NOT EXISTS idx_original_path ON media_items(original_path);",
        )?;
        // Migración idempotente de las columnas del sidecar XMP, para que una
        // base vieja ya poblada se siga abriendo sin perder sus filas.
        Self::ensure_metadata_columns(&conn)?;
        // Las tablas de álbumes (colecciones manuales). `IF NOT EXISTS` es la
        // migración: una base vieja las gana al abrirse, sin tocar `media_items`.
        Self::init_album_tables(&conn)?;
        Ok(())
    }

    /// Crea las tablas de álbumes si faltan. Un **álbum** es una colección manual
    /// con nombre; `album_items` es la unión muchos-a-muchos con `media_items`,
    /// así una foto puede estar en varios álbumes y un álbum juntar fotos de
    /// cualquier carpeta. La clave primaria compuesta `(album_id, media_id)` hace
    /// que agregar dos veces la misma foto no la duplique. Los dos `ON DELETE
    /// CASCADE` cierran las dos puntas: borrar un álbum se lleva sus membresías
    /// (las fotos quedan), y borrar una foto del índice limpia las suyas (los
    /// álbumes quedan). `position` ordena los ítems dentro del álbum en el orden
    /// en que se agregaron.
    fn init_album_tables(conn: &Connection) -> SqliteResult<()> {
        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS albums (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                name TEXT NOT NULL,
                created_at DATETIME DEFAULT CURRENT_TIMESTAMP
            );

            CREATE TABLE IF NOT EXISTS album_items (
                album_id INTEGER NOT NULL,
                media_id INTEGER NOT NULL,
                position INTEGER NOT NULL DEFAULT 0,
                added_at DATETIME DEFAULT CURRENT_TIMESTAMP,
                PRIMARY KEY (album_id, media_id),
                FOREIGN KEY (album_id) REFERENCES albums(id) ON DELETE CASCADE,
                FOREIGN KEY (media_id) REFERENCES media_items(id) ON DELETE CASCADE
            );

            CREATE INDEX IF NOT EXISTS idx_album_items_media ON album_items(media_id);",
        )
    }

    /// Agrega `rating`, `tags` y `phash` si todavía no están. SQLite no tiene
    /// `ADD COLUMN IF NOT EXISTS`, así que primero se mira `PRAGMA table_info`
    /// y sólo se agrega lo que falta. Correrla de nuevo no hace nada.
    fn ensure_metadata_columns(conn: &Connection) -> SqliteResult<()> {
        let existing: std::collections::HashSet<String> = {
            let mut stmt = conn.prepare("PRAGMA table_info(media_items)")?;
            let names = stmt.query_map([], |row| row.get::<_, String>(1))?;
            names.collect::<Result<_, _>>()?
        };
        if !existing.contains("rating") {
            conn.execute("ALTER TABLE media_items ADD COLUMN rating INTEGER", [])?;
        }
        if !existing.contains("tags") {
            conn.execute("ALTER TABLE media_items ADD COLUMN tags TEXT", [])?;
        }
        // Hash perceptual de la imagen, para agrupar duplicados. Se guarda como
        // INTEGER (los 64 bits del hash, reinterpretados como i64: SQLite no
        // tiene enteros sin signo). `NULL` en los videos y en las filas que se
        // indexaron antes de esta columna, hasta que se vuelvan a escanear.
        if !existing.contains("phash") {
            conn.execute("ALTER TABLE media_items ADD COLUMN phash INTEGER", [])?;
        }
        // Ubicación GPS de la foto, para el mapa: la latitud y la longitud en
        // grados decimales con signo (REAL), `NULL` en los videos y en las fotos
        // sin GPS. `gps_checked` marca que ya se leyó el EXIF de esa imagen —haya
        // dado ubicación o no—, para que el relleno no vuelva a abrir el archivo
        // en cada escaneo; es `NULL` hasta que se comprueba.
        if !existing.contains("lat") {
            conn.execute("ALTER TABLE media_items ADD COLUMN lat REAL", [])?;
        }
        if !existing.contains("lon") {
            conn.execute("ALTER TABLE media_items ADD COLUMN lon REAL", [])?;
        }
        if !existing.contains("gps_checked") {
            conn.execute("ALTER TABLE media_items ADD COLUMN gps_checked INTEGER", [])?;
        }
        // Fecha de modificación del archivo (nanosegundos desde el epoch, INTEGER),
        // la otra mitad de la firma que detecta una edición in situ: junto con
        // `file_size` dice si el contenido de una ruta ya vista cambió, para
        // reindexarla en vez de confiar en que la ruta basta. `NULL` en las filas
        // anteriores a esta columna, hasta que el próximo escaneo les guarda la
        // firma (ver `scanner::reconcile_entry`).
        if !existing.contains("mtime") {
            conn.execute("ALTER TABLE media_items ADD COLUMN mtime INTEGER", [])?;
        }
        // Precisión de la fecha de captura corregida a mano: `full`/`month`/`year`.
        // `NULL` en las filas cuya fecha derivó el escaneo (sin corregir) y en las
        // anteriores a esta columna. Un valor presente marca la fecha como fijada,
        // y el upsert deja de pisar `created_at` al reindexar.
        if !existing.contains("date_precision") {
            conn.execute("ALTER TABLE media_items ADD COLUMN date_precision TEXT", [])?;
        }
        // Descripción o nota libre del sidecar XMP (`dc:description`), cacheada
        // para mostrarla y para la búsqueda unificada. `NULL` en los videos, en
        // las fotos sin nota y en las filas anteriores a esta columna, hasta que
        // el próximo escaneo la copie del sidecar.
        if !existing.contains("description") {
            conn.execute("ALTER TABLE media_items ADD COLUMN description TEXT", [])?;
        }
        // Identidad (`mtime`, `size`) del sidecar que ESTA fila reconoce como propio
        // (#112). Decide la pertenencia contra la fila y no contra el archivo: una
        // edición in situ cambia la identidad del archivo pero el sidecar sigue siendo
        // el mismo, así que comparar contra el archivo lo marcaría ajeno y se perdería
        // su develop/puntaje/tags. Se graba cuando un sidecar con `vsk:FileId` coincide
        // con el archivo (alta nueva propia, relleno de una fila vieja, o un guardado),
        // y se conserva a través de las ediciones in situ. `NULL` en las filas sin
        // pertenencia conocida —videos, fotos sin sidecar propio, y filas anteriores a
        // estas columnas—: ahí la comparación cae al archivo, como antes de #112.
        if !existing.contains("owned_sidecar_mtime") {
            conn.execute(
                "ALTER TABLE media_items ADD COLUMN owned_sidecar_mtime INTEGER",
                [],
            )?;
        }
        if !existing.contains("owned_sidecar_size") {
            conn.execute(
                "ALTER TABLE media_items ADD COLUMN owned_sidecar_size INTEGER",
                [],
            )?;
        }
        Ok(())
    }

    /// Alta o actualización por ruta. Se hace con `ON CONFLICT ... DO UPDATE`
    /// en vez de `INSERT OR REPLACE`: el REPLACE borra la fila y la recrea, lo
    /// que perdería el puntaje y los tags (y el `id`) de una imagen ya indexada.
    /// Acá, al reindexar, el puntaje y los tags que ya estaban se conservan si el
    /// `MediaItem` entrante no los trae: `rating`/`tags` se pasan como `NULL`
    /// cuando vienen vacíos y el `COALESCE` deja lo que había.
    ///
    /// Al reindexar **no** se toca `file_size`: es la mitad «tamaño» de la firma
    /// de frescura (junto con `mtime`) y la avanza sólo `set_signature`, como
    /// último paso y únicamente si los datos derivados quedaron actualizados. Si
    /// se adelantara acá, una edición que sólo cambia el tamaño seguida de un
    /// fallo al guardar un derivado dejaría el tamaño nuevo junto al `mtime`
    /// viejo: el próximo escaneo vería la firma «al día» y no reprocesaría la
    /// foto. En un alta nueva sí se inserta (es su valor inicial).
    pub fn insert_or_update_media(&self, item: &MediaItem) -> SqliteResult<()> {
        let conn = self.conn.lock().unwrap();
        Self::insert_or_update_media_conn(&conn, item)
    }

    /// El SQL del alta/actualización, sobre una conexión ya tomada —la conexión
    /// directa o una transacción—. Lo comparten el método suelto de arriba y el
    /// alta transaccional [`Database::index_entry_atomic`], para no duplicar la
    /// sentencia ni su semántica de `COALESCE`.
    fn insert_or_update_media_conn(conn: &Connection, item: &MediaItem) -> SqliteResult<()> {
        conn.execute(
            "INSERT INTO media_items (original_path, thumbnail_path, media_type, created_at, file_size, rating, tags, date_precision, description)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
             ON CONFLICT(original_path) DO UPDATE SET
                thumbnail_path = excluded.thumbnail_path,
                media_type = excluded.media_type,
                created_at = CASE
                    WHEN media_items.date_precision IS NOT NULL THEN media_items.created_at
                    ELSE excluded.created_at
                END,
                rating = COALESCE(excluded.rating, media_items.rating),
                tags = COALESCE(excluded.tags, media_items.tags),
                date_precision = COALESCE(excluded.date_precision, media_items.date_precision),
                description = COALESCE(excluded.description, media_items.description)",
            params![
                &item.original_path,
                &item.thumbnail_path,
                &item.media_type,
                &item.created_at,
                &item.file_size,
                item.rating,
                tags_to_json(&item.tags),
                &item.date_precision,
                description_to_db(&item.description),
            ],
        )?;
        Ok(())
    }

    pub fn get_by_path(&self, path: &str) -> SqliteResult<Option<MediaItem>> {
        let conn = self.conn.lock().unwrap();
        conn.query_row(
            &format!("SELECT {MEDIA_COLUMNS} FROM media_items WHERE original_path = ?1"),
            params![path],
            row_to_item,
        )
        .optional()
    }

    /// Sólo para pruebas: corre SQL crudo (p. ej. un `CREATE TEMP TRIGGER` que
    /// hace fallar un `UPDATE`) para inyectar fallos de forma determinista.
    #[cfg(test)]
    pub(crate) fn exec_for_test(&self, sql: &str) -> SqliteResult<()> {
        self.conn.lock().unwrap().execute_batch(sql)?;
        Ok(())
    }

    /// La fila de una ruta junto con su `mtime` guardado, en una sola consulta:
    /// el escáner necesita las dos cosas para decidir si la foto cambió in situ
    /// —el tamaño y el puntaje/tags del `MediaItem`, y la fecha de modificación
    /// de la firma—. `mtime` es `None` en las filas anteriores a esa columna.
    /// `None` si la ruta no está indexada. El `mtime` queda fuera del `MediaItem`
    /// —como el `phash` y las coordenadas— porque es un detalle del índice, no
    /// algo que la galería muestre.
    pub fn entry_with_mtime(&self, path: &str) -> SqliteResult<Option<(MediaItem, Option<i64>)>> {
        let conn = self.conn.lock().unwrap();
        conn.query_row(
            &format!("SELECT {MEDIA_COLUMNS}, mtime FROM media_items WHERE original_path = ?1"),
            params![path],
            |row| Ok((row_to_item(row)?, row.get::<_, Option<i64>>(10)?)),
        )
        .optional()
    }

    /// Fija el puntaje de una imagen ya indexada, sin tocar sus tags. No hace
    /// nada si la ruta no está en el índice.
    pub fn set_rating(&self, path: &str, rating: Option<u8>) -> SqliteResult<()> {
        let conn = self.conn.lock().unwrap();
        Self::set_rating_conn(&conn, path, rating)
    }

    fn set_rating_conn(conn: &Connection, path: &str, rating: Option<u8>) -> SqliteResult<()> {
        conn.execute(
            "UPDATE media_items SET rating = ?1 WHERE original_path = ?2",
            params![rating, path],
        )?;
        Ok(())
    }

    /// Fija las etiquetas de una imagen ya indexada, sin tocar su puntaje. Una
    /// lista vacía deja la columna en `NULL` (sin tags).
    pub fn set_tags(&self, path: &str, tags: &[String]) -> SqliteResult<()> {
        let conn = self.conn.lock().unwrap();
        Self::set_tags_conn(&conn, path, tags)
    }

    fn set_tags_conn(conn: &Connection, path: &str, tags: &[String]) -> SqliteResult<()> {
        conn.execute(
            "UPDATE media_items SET tags = ?1 WHERE original_path = ?2",
            params![tags_to_json(tags), path],
        )?;
        Ok(())
    }

    /// Fija la descripción de una imagen ya indexada, sin tocar sus otros campos.
    /// Una nota vacía o en blanco deja la columna en `NULL` (sin descripción). No
    /// hace nada si la ruta no está en el índice.
    pub fn set_description(&self, path: &str, description: Option<&str>) -> SqliteResult<()> {
        let conn = self.conn.lock().unwrap();
        Self::set_description_conn(&conn, path, description)
    }

    fn set_description_conn(
        conn: &Connection,
        path: &str,
        description: Option<&str>,
    ) -> SqliteResult<()> {
        conn.execute(
            "UPDATE media_items SET description = ?1 WHERE original_path = ?2",
            params![description_to_db(&description.map(str::to_string)), path],
        )?;
        Ok(())
    }

    /// Guarda el hash perceptual de una imagen ya indexada. El `u64` se
    /// reinterpreta como `i64` para la columna INTEGER (misma representación de
    /// bits); al leerlo se hace el camino inverso. No hace nada si la ruta no
    /// está en el índice.
    pub fn set_phash(&self, path: &str, phash: u64) -> SqliteResult<()> {
        let conn = self.conn.lock().unwrap();
        Self::set_phash_conn(&conn, path, phash)
    }

    fn set_phash_conn(conn: &Connection, path: &str, phash: u64) -> SqliteResult<()> {
        conn.execute(
            "UPDATE media_items SET phash = ?1 WHERE original_path = ?2",
            params![phash as i64, path],
        )?;
        Ok(())
    }

    /// Pone en `NULL` el hash perceptual de una imagen ya indexada. Se usa al
    /// reprocesar una foto cuyo hash nuevo no es fiable (p. ej. una imagen casi
    /// plana): sin esto conservaría el hash viejo y la detección de duplicados la
    /// seguiría agrupando con datos obsoletos. En una imagen sin hash es un no-op.
    /// No hace nada si la ruta no está en el índice.
    pub fn clear_phash(&self, path: &str) -> SqliteResult<()> {
        let conn = self.conn.lock().unwrap();
        Self::clear_phash_conn(&conn, path)
    }

    fn clear_phash_conn(conn: &Connection, path: &str) -> SqliteResult<()> {
        conn.execute(
            "UPDATE media_items SET phash = NULL WHERE original_path = ?1",
            params![path],
        )?;
        Ok(())
    }

    /// Guarda la firma del archivo —su fecha de modificación (`mtime`, en
    /// nanosegundos desde el epoch) y su tamaño— de una ruta ya indexada. Es lo
    /// que, en el próximo escaneo, dice si la foto se editó in situ: una firma
    /// distinta a la del disco dispara el reindexado. Se escribe al indexar (o
    /// reindexar) la foto y al rellenar la firma de una fila vieja. No hace nada
    /// si la ruta no está en el índice.
    pub fn set_signature(&self, path: &str, mtime: i64, file_size: i64) -> SqliteResult<()> {
        let conn = self.conn.lock().unwrap();
        Self::set_signature_conn(&conn, path, mtime, file_size)
    }

    fn set_signature_conn(
        conn: &Connection,
        path: &str,
        mtime: i64,
        file_size: i64,
    ) -> SqliteResult<()> {
        conn.execute(
            "UPDATE media_items SET mtime = ?1, file_size = ?2 WHERE original_path = ?3",
            params![mtime, file_size, path],
        )?;
        Ok(())
    }

    /// La identidad `(mtime, size)` del sidecar que esta fila reconoce como propio
    /// (#112), o `None` si la fila no tiene pertenencia conocida (ambas columnas
    /// `NULL`: foto sin sidecar propio, video, o fila anterior a estas columnas).
    /// Quien lee un sidecar compara su `vsk:FileId` contra esta identidad —no contra
    /// el archivo— para que una edición in situ (que cambia la identidad del archivo
    /// pero no la del sidecar) siga contando como propia. `None` hace que la
    /// comparación caiga al archivo, el comportamiento previo a #112.
    pub fn owned_sidecar(&self, path: &str) -> SqliteResult<Option<(i64, i64)>> {
        let conn = self.conn.lock().unwrap();
        conn.query_row(
            "SELECT owned_sidecar_mtime, owned_sidecar_size FROM media_items \
             WHERE original_path = ?1",
            params![path],
            |row| Ok((row.get::<_, Option<i64>>(0)?, row.get::<_, Option<i64>>(1)?)),
        )
        .optional()
        .map(|pair| match pair {
            Some((Some(mtime), Some(size))) => Some((mtime, size)),
            _ => None,
        })
    }

    /// Fija (o limpia, con `None`) la identidad del sidecar propio de una fila
    /// indexada. `Some((mtime, size))` graba las dos columnas; `None` las deja en
    /// `NULL`. No hace nada si la ruta no está en el índice.
    pub fn set_owned_sidecar(&self, path: &str, identity: Option<(i64, i64)>) -> SqliteResult<()> {
        let conn = self.conn.lock().unwrap();
        Self::set_owned_sidecar_conn(&conn, path, identity)
    }

    fn set_owned_sidecar_conn(
        conn: &Connection,
        path: &str,
        identity: Option<(i64, i64)>,
    ) -> SqliteResult<()> {
        let (mtime, size) = match identity {
            Some((mtime, size)) => (Some(mtime), Some(size)),
            None => (None, None),
        };
        conn.execute(
            "UPDATE media_items SET owned_sidecar_mtime = ?1, owned_sidecar_size = ?2 \
             WHERE original_path = ?3",
            params![mtime, size, path],
        )?;
        Ok(())
    }

    /// Guarda la ubicación GPS de una imagen ya indexada y la marca como
    /// comprobada. Con `Some` deja la latitud y la longitud; con `None` —la foto
    /// no tiene GPS o no se pudo leer— las deja en `NULL`, pero igual marca
    /// `gps_checked`: así el relleno sabe que ya la miró y no vuelve a abrir el
    /// archivo en el próximo escaneo. No hace nada si la ruta no está indexada.
    pub fn set_coordinates(&self, path: &str, coords: Option<Coordinates>) -> SqliteResult<()> {
        let conn = self.conn.lock().unwrap();
        Self::set_coordinates_conn(&conn, path, coords)
    }

    fn set_coordinates_conn(
        conn: &Connection,
        path: &str,
        coords: Option<Coordinates>,
    ) -> SqliteResult<()> {
        conn.execute(
            "UPDATE media_items SET lat = ?1, lon = ?2, gps_checked = 1 WHERE original_path = ?3",
            params![coords.map(|c| c.lat), coords.map(|c| c.lon), path],
        )?;
        Ok(())
    }

    /// Fija la fecha de captura corregida de una imagen ya indexada: escribe
    /// `created_at` con el valor canónico y `date_precision` con su precisión
    /// (`"full"`/`"month"`/`"year"`). Un `date_precision` no nulo deja la fecha
    /// **fijada**, así el próximo escaneo no la vuelve a derivar del EXIF.
    ///
    /// Devuelve cuántas filas cambió: `0` si la ruta no está en el índice, para que
    /// quien llama no confirme una corrección que no se guardó.
    pub fn set_capture_date(
        &self,
        path: &str,
        created_at: &str,
        precision: &str,
    ) -> SqliteResult<usize> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "UPDATE media_items SET created_at = ?1, date_precision = ?2 WHERE original_path = ?3",
            params![created_at, precision, path],
        )
    }

    /// La fecha efectiva y su precisión que el índice tiene ahora para una ruta.
    /// `None` si la ruta no está indexada. La exportación XMP del lote la re-lee
    /// bajo el candado por ruta para no pisar el sidecar con una fecha vieja si una
    /// edición individual la cambió entre la transacción del lote y su exportación.
    pub fn capture_date_of(&self, path: &str) -> SqliteResult<Option<(String, Option<String>)>> {
        let conn = self.conn.lock().unwrap();
        conn.query_row(
            "SELECT created_at, date_precision FROM media_items WHERE original_path = ?1",
            params![path],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()
    }

    /// Desplaza la fecha de captura de varias imágenes por un offset con signo en
    /// segundos, en una única transacción. Para cada ruta lee el `created_at`
    /// actual, le aplica el offset con [`crate::indexer::capture_date::shift`] y lo
    /// reescribe dejando la fecha fijada: la que no tenía precisión pasa a
    /// `"full"`, y la que ya era parcial conserva la suya (desplazar el reloj no
    /// cambia cuánto de la fecha es real). Las rutas que no están en el índice, o
    /// cuyo `created_at` no se puede parsear, se saltean.
    ///
    /// Devuelve, por cada foto efectivamente desplazada, su ruta, el `created_at`
    /// nuevo y su precisión, para que quien llama pueda reflejarlo en el XMP.
    pub fn shift_capture_dates(
        &self,
        paths: &[String],
        offset_seconds: i64,
    ) -> SqliteResult<Vec<(String, String, String)>> {
        let mut conn = self.conn.lock().unwrap();
        let tx = conn.transaction()?;
        let mut updated = Vec::new();
        for path in paths {
            let row: Option<(String, Option<String>)> = tx
                .query_row(
                    "SELECT created_at, date_precision FROM media_items WHERE original_path = ?1",
                    params![path],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .optional()?;
            let Some((created_at, precision)) = row else {
                continue;
            };
            let Some(shifted) = crate::indexer::capture_date::shift(&created_at, offset_seconds)
            else {
                continue;
            };
            let precision = precision.unwrap_or_else(|| {
                crate::indexer::capture_date::Precision::Full
                    .as_str()
                    .to_string()
            });
            tx.execute(
                "UPDATE media_items SET created_at = ?1, date_precision = ?2 WHERE original_path = ?3",
                params![shifted, precision, path],
            )?;
            updated.push((path.clone(), shifted, precision));
        }
        tx.commit()?;
        Ok(updated)
    }

    /// Da de alta (o actualiza) una entrada del índice con todos sus datos
    /// derivados en una ÚNICA transacción SQLite: la fila, el puntaje y los tags
    /// del sidecar, la ubicación GPS, el hash perceptual y, al final, la firma de
    /// frescura. O commitea todo, o revierte y la base no observa nada.
    ///
    /// Es lo que cierra la ventana de #77: antes el alta eran sentencias sueltas,
    /// cada una tomando el `Mutex<Connection>` por su cuenta, y un corte del
    /// proceso entre medio dejaba una fila a medias —insertada pero sin firma—.
    /// Esa fila parcial engañaba a `reconcile_entry`: con `mtime` NULL la toma por
    /// una fila vieja anterior a la firma, le rellena la firma y la da por «al
    /// día» sin reprocesarla, así que sus derivados nunca se completaban. Con la
    /// transacción, un corte deja la base sin la fila y el próximo escaneo la trata
    /// como nueva. El invariante de #75 —la firma es el último dato— sigue vigente;
    /// ahora lo garantiza el motor, no el orden de los llamados.
    ///
    /// El orden de las sentencias y sus condiciones son los mismos que tenía la
    /// secuencia suelta en `scanner::process_candidate`, para no cambiar el
    /// comportamiento salvo por la atomicidad. La miniatura NO entra acá: es un
    /// archivo en disco, no es transaccionable, y se escribe antes (ver #77).
    pub fn index_entry_atomic(&self, entry: &IndexEntry) -> SqliteResult<()> {
        let mut conn = self.conn.lock().unwrap();
        let tx = conn.transaction()?;
        let path = entry.item.original_path.as_str();

        Self::insert_or_update_media_conn(&tx, entry.item)?;

        // Puntaje, tags y descripción autoritativos sólo si hubo sidecar legible
        // (incluso vaciándolos): el alta los dejó con el `COALESCE` que preserva
        // lo viejo.
        if entry.apply_metadata {
            Self::set_rating_conn(&tx, path, entry.item.rating)?;
            Self::set_tags_conn(&tx, path, &entry.item.tags)?;
            Self::set_description_conn(&tx, path, entry.item.description.as_deref())?;
        }

        // Ubicación: toda imagen leída se marca comprobada (con GPS o sin él); un
        // video no trae `coords` y no toca la columna.
        if let Some(coords) = entry.coords {
            Self::set_coordinates_conn(&tx, path, coords)?;
        }

        // Hash: se guarda si es fiable; si no (una foto casi plana) se limpia el
        // anterior para no agrupar con datos obsoletos. Un video no trae hash.
        if let Some(ph) = entry.phash {
            if phash::is_reliable(ph) {
                Self::set_phash_conn(&tx, path, ph)?;
            } else {
                Self::clear_phash_conn(&tx, path)?;
            }
        }

        // La firma, lo último: ya con todo lo derivado escrito dentro de la misma
        // transacción, nunca dice «al día» sobre datos que no se guardaron.
        Self::set_signature_conn(&tx, path, entry.signature.0, entry.signature.1)?;

        tx.commit()
    }

    /// Quita una fila del índice por su ruta. Se usa al mandar un archivo a la
    /// papelera: la foto ya no está donde la apunta el índice, así que su
    /// entrada se va con ella. No toca el archivo en disco (de eso se encarga
    /// quien llama) ni la miniatura en la cache.
    pub fn remove_by_path(&self, path: &str) -> SqliteResult<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "DELETE FROM media_items WHERE original_path = ?1",
            params![path],
        )?;
        Ok(())
    }

    /// Las rutas de las imágenes indexadas que todavía no tienen hash
    /// perceptual. Son las que se indexaron antes de que existiera la columna
    /// (o las que el escáner saltó por estar ya en el índice): el escáner les
    /// calcula el hash una sola vez con esto, para que la detección de
    /// duplicados funcione también sobre una biblioteca ya armada y no sólo
    /// sobre lo que se indexe de cero. Los videos no llevan hash y no entran.
    pub fn images_missing_phash(&self) -> SqliteResult<Vec<String>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT original_path FROM media_items \
             WHERE media_type = 'image' AND phash IS NULL",
        )?;
        let paths = stmt
            .query_map([], |row| row.get::<_, String>(0))?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(paths)
    }

    /// Las rutas de las imágenes indexadas cuya ubicación GPS todavía no se
    /// comprobó: las que se indexaron antes de que existiera la columna, o las
    /// que el escáner saltó por estar ya en el índice. El relleno les lee el
    /// EXIF una sola vez con esto y las marca; después quedan comprobadas y no
    /// vuelven a entrar, tengan GPS o no. Los videos no llevan GPS y no entran.
    pub fn images_missing_gps(&self) -> SqliteResult<Vec<String>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT original_path FROM media_items \
             WHERE media_type = 'image' AND gps_checked IS NULL",
        )?;
        let paths = stmt
            .query_map([], |row| row.get::<_, String>(0))?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(paths)
    }

    /// Las rutas de las filas del índice cuyo `file_size` está en `sizes`. Sirve
    /// a la importación para acotar la deduplicación por contenido: sólo hace
    /// falta abrir y hashear los archivos de la biblioteca que miden lo mismo que
    /// algún archivo de origen; los demás no pueden ser idénticos byte a byte.
    /// `sizes` llega ya en lotes acotados (el que llama lo trocea) para no pasar
    /// del límite de variables ligadas de SQLite. Con `sizes` vacío no consulta.
    pub fn paths_with_file_sizes(&self, sizes: &[i64]) -> SqliteResult<Vec<String>> {
        if sizes.is_empty() {
            return Ok(Vec::new());
        }
        let conn = self.conn.lock().unwrap();
        let placeholders = vec!["?"; sizes.len()].join(",");
        let mut stmt = conn.prepare(&format!(
            "SELECT original_path FROM media_items WHERE file_size IN ({placeholders})"
        ))?;
        let paths = stmt
            .query_map(rusqlite::params_from_iter(sizes.iter()), |row| {
                row.get::<_, String>(0)
            })?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(paths)
    }

    /// Los grupos de candidatos a duplicado del índice.
    ///
    /// Toma todas las imágenes que tienen hash perceptual, las agrupa por
    /// cercanía (distancia de Hamming ≤ `threshold`) y devuelve un `MediaItem`
    /// completo por cada una, agrupados. Sólo aparecen los grupos de dos o más;
    /// una imagen sin pareja no es duplicado de nada. Dentro de cada grupo los
    /// elementos salen de la más nueva a la más vieja, para que la UI muestre
    /// primero la copia reciente.
    pub fn duplicate_groups(&self, threshold: u32) -> SqliteResult<Vec<Vec<MediaItem>>> {
        // El guard de la conexión se suelta apenas se leyeron las filas: el
        // agrupamiento es O(n²) (compara todos los hashes contra todos) y
        // mantenerlo tomado dejaría esperando al escáner, a los filtros y al
        // visor, que comparten esta misma conexión.
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(&format!(
            "SELECT {MEDIA_COLUMNS}, phash FROM media_items WHERE phash IS NOT NULL"
        ))?;
        // `row_to_item` lee las columnas 0..=9; el `phash` es la 10.
        let rows: Vec<(MediaItem, u64)> = stmt
            .query_map([], |row| {
                let item = row_to_item(row)?;
                let stored: i64 = row.get(10)?;
                Ok((item, stored as u64))
            })?
            .collect::<Result<Vec<_>, _>>()?;
        drop(stmt);
        drop(conn);

        let hashes: Vec<(i64, u64)> = rows.iter().map(|(item, h)| (item.id, *h)).collect();
        let groups = phash::group_duplicates(&hashes, threshold);

        let by_id: std::collections::HashMap<i64, MediaItem> =
            rows.into_iter().map(|(item, _)| (item.id, item)).collect();

        // `group_duplicates` ordena los ids por valor; acá se reordena cada
        // grupo por fecha de captura descendente, que es lo que la vista espera.
        let result = groups
            .into_iter()
            .map(|ids| {
                let mut items: Vec<MediaItem> = ids
                    .into_iter()
                    .filter_map(|id| by_id.get(&id).cloned())
                    .collect();
                items.sort_by(|a, b| b.created_at.cmp(&a.created_at));
                items
            })
            .collect();
        Ok(result)
    }

    /// Las imágenes del índice que tienen ubicación GPS, para el mapa. Cada una
    /// viene como un `MediaItem` completo más sus coordenadas, de la más nueva a
    /// la más vieja, igual que la galería. Las fotos sin GPS y los videos no
    /// tienen `lat`/`lon` y quedan afuera: el mapa sólo muestra lo geolocalizado.
    pub fn geolocated(&self) -> SqliteResult<Vec<GeolocatedItem>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(&format!(
            "SELECT {MEDIA_COLUMNS}, lat, lon FROM media_items \
             WHERE lat IS NOT NULL AND lon IS NOT NULL \
             ORDER BY created_at DESC"
        ))?;
        // `row_to_item` lee las columnas 0..=9; la latitud es la 10 y la
        // longitud la 11.
        let items = stmt
            .query_map([], |row| {
                let item = row_to_item(row)?;
                let lat: f64 = row.get(10)?;
                let lon: f64 = row.get(11)?;
                Ok(GeolocatedItem { item, lat, lon })
            })?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(items)
    }

    /// Busca sobre el índice con los filtros que traiga `filter`; sin ninguno,
    /// devuelve todo. Cada campo presente agrega una condición a una sola
    /// consulta, siempre ordenada por fecha de captura, lo más nuevo primero.
    pub fn search(&self, filter: &MediaFilter) -> SqliteResult<Vec<MediaItem>> {
        let conn = self.conn.lock().unwrap();

        let mut sql = format!("SELECT {MEDIA_COLUMNS} FROM media_items WHERE 1 = 1");
        // Todos los parámetros son texto; se ligan en orden a los `?` anónimos.
        let mut args: Vec<String> = Vec::new();

        // Los filtros estructurados —carpeta, tipo, rango de fechas— viven en SQL
        // porque son columnas que la consulta puede comparar directo. El texto
        // libre y la etiqueta se resuelven en Rust, más abajo: la búsqueda
        // unificada mira también las etiquetas, que viven como JSON en la columna
        // `tags` y no entran en el `WHERE`.
        if let Some(folder) = non_empty(&filter.folder) {
            sql.push_str(&format!(
                " AND ulower({SQL_DIR}) LIKE '%' || ? || '%' ESCAPE '\\'"
            ));
            args.push(escape_like(&folder.to_lowercase()));
        }
        if let Some(media_type) = non_empty(&filter.media_type) {
            sql.push_str(" AND media_type = ?");
            args.push(media_type.to_string());
        }
        // `date(...)` compara por día, así que el límite superior incluye todo
        // ese día sin importar la hora de captura.
        if let Some(from) = non_empty(&filter.date_from) {
            sql.push_str(" AND date(created_at) >= date(?)");
            args.push(from.to_string());
        }
        if let Some(to) = non_empty(&filter.date_to) {
            sql.push_str(" AND date(created_at) <= date(?)");
            args.push(to.to_string());
        }

        sql.push_str(" ORDER BY created_at DESC");

        let mut stmt = conn.prepare(&sql)?;
        let mut items = stmt
            .query_map(params_from_iter(args.iter()), row_to_item)?
            .collect::<Result<Vec<_>, _>>()?;

        // Búsqueda unificada de texto: el ítem entra si la aguja aparece en el
        // nombre del archivo, en la descripción o en alguna de sus etiquetas. Se
        // resuelve en Rust —y no en SQL— para mirar los tres orígenes con la misma
        // regla, incluidas las etiquetas, que son JSON en la columna `tags`. Una
        // aguja en blanco no filtra, igual que los demás campos.
        if let Some(needle) = non_empty(&filter.query) {
            let needle = needle.to_lowercase();
            items.retain(|item| media_matches_text(item, &needle));
        }

        // El filtro por etiqueta es inclusivo de descendientes y se resuelve
        // acá: las etiquetas son JSON en la columna `tags`, así que no entran en
        // el `WHERE`. Una etiqueta vacía no filtra, igual que los demás campos.
        if let Some(tag) = non_empty(&filter.tags) {
            if let Some(tag) = crate::indexer::tag_tree::normalize_tag_path(&tag) {
                items.retain(|item| {
                    item.tags.iter().any(|owned| {
                        // La etiqueta guardada se normaliza antes de comparar: una
                        // grafía vieja (`"viaje | japón"`, que el escaneo importa tal
                        // cual) también cuenta como descendiente de `"viaje"`.
                        crate::indexer::tag_tree::normalize_tag_path(owned).is_some_and(|owned| {
                            crate::indexer::tag_tree::is_descendant_or_self(&owned, &tag)
                        })
                    })
                });
            }
        }

        Ok(items)
    }

    /// Cuenta, sobre todas las imágenes, en cuántas aparece cada etiqueta canónica.
    /// Es la materia prima del árbol del gestor ([`crate::indexer::tag_tree::build_tag_tree`]).
    /// Las etiquetas se recorren en Rust porque viven como JSON en la columna
    /// `tags`; un JSON corrupto cuenta como «sin etiquetas» y no rompe el conteo.
    ///
    /// Las etiquetas de cada imagen se **normalizan y deduplican** antes de sumar,
    /// con [`crate::indexer::tag_tree::normalize_tag_list`]: una imagen que por su
    /// grafía vieja tenga `"a| b"` y `"a|b"` cuenta una sola vez para `"a|b"`
    /// —`TagNode.count` es cantidad de imágenes—, mientras que la misma etiqueta en
    /// imágenes distintas sigue sumando por separado.
    pub fn tag_counts(&self) -> SqliteResult<Vec<(String, usize)>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare("SELECT tags FROM media_items WHERE tags IS NOT NULL")?;
        let rows = stmt.query_map([], |row| row.get::<_, String>(0))?;

        let mut counts: std::collections::HashMap<String, usize> = std::collections::HashMap::new();
        for row in rows {
            let json = row?;
            if let Ok(tags) = serde_json::from_str::<Vec<String>>(&json) {
                for tag in crate::indexer::tag_tree::normalize_tag_list(tags) {
                    *counts.entry(tag).or_default() += 1;
                }
            }
        }
        Ok(counts.into_iter().collect())
    }

    /// Las etiquetas que el autocompletado del campo de búsqueda ofrece para un
    /// prefijo, de la más relevante a la menos y a lo sumo `limit`. Se arma sobre
    /// [`Self::tag_counts`] —así una etiqueta más usada pesa más— y el orden lo
    /// decide [`rank_tag_suggestions`]. Con el prefijo en blanco devuelve las más
    /// usadas.
    pub fn tag_suggestions(&self, prefix: &str, limit: usize) -> SqliteResult<Vec<String>> {
        let counts = self.tag_counts()?;
        Ok(rank_tag_suggestions(&counts, prefix, limit))
    }

    /// Las carpetas de origen distintas del índice (el directorio de cada
    /// ruta), ordenadas, para ofrecerlas como filtro. Usa la misma expresión
    /// `SQL_DIR` que la búsqueda por carpeta, así lo que se ofrece y lo que
    /// filtra son lo mismo.
    pub fn distinct_folders(&self) -> SqliteResult<Vec<String>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(&format!(
            "SELECT DISTINCT {SQL_DIR} AS dir FROM media_items WHERE dir <> '' ORDER BY dir"
        ))?;
        let folders = stmt
            .query_map([], |row| row.get::<_, String>(0))?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(folders)
    }

    pub fn count(&self) -> SqliteResult<i64> {
        let conn = self.conn.lock().unwrap();
        conn.query_row("SELECT COUNT(*) FROM media_items", [], |row| row.get(0))
    }

    // ─── Álbumes ─────────────────────────────────────────────────────────────
    // Colecciones manuales de fotos y videos, independientes de las carpetas del
    // disco. El nombre llega ya normalizado desde el comando (recortado y no
    // vacío); acá sólo se guarda y se consulta.

    /// Crea un álbum vacío y devuelve su `id`. No exige que el nombre sea único:
    /// dos álbumes distintos pueden llamarse igual (los distingue el `id`), como
    /// en las carpetas de fotos del teléfono.
    pub fn create_album(&self, name: &str) -> SqliteResult<i64> {
        let conn = self.conn.lock().unwrap();
        conn.execute("INSERT INTO albums (name) VALUES (?1)", params![name])?;
        Ok(conn.last_insert_rowid())
    }

    /// Renombra un álbum. Devuelve cuántas filas cambió: `0` si no hay un álbum
    /// con ese `id` (el comando lo traduce a «álbum no encontrado»).
    pub fn rename_album(&self, id: i64, name: &str) -> SqliteResult<usize> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "UPDATE albums SET name = ?1 WHERE id = ?2",
            params![name, id],
        )
    }

    /// Borra un álbum. El `ON DELETE CASCADE` de `album_items` se lleva sus
    /// membresías; las fotos no se tocan. Devuelve cuántos álbumes borró (`0` si
    /// el `id` no existía: borrar algo que ya no está no es un error).
    pub fn delete_album(&self, id: i64) -> SqliteResult<usize> {
        let conn = self.conn.lock().unwrap();
        conn.execute("DELETE FROM albums WHERE id = ?1", params![id])
    }

    /// Todos los álbumes con su conteo de ítems, ordenados por nombre sin mirar
    /// mayúsculas (con `ulower`, que baja a minúsculas pero no pliega acentos:
    /// «Álbum» ordena por su `á`, no junto a «a») y después por `id` para un orden
    /// estable entre homónimos. El `LEFT JOIN` cuenta `0` en un álbum vacío en
    /// lugar de dejarlo afuera.
    pub fn list_albums(&self) -> SqliteResult<Vec<Album>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT a.id, a.name, COUNT(ai.media_id) \
             FROM albums a LEFT JOIN album_items ai ON ai.album_id = a.id \
             GROUP BY a.id, a.name \
             ORDER BY ulower(a.name), a.id",
        )?;
        let albums = stmt
            .query_map([], |row| {
                Ok(Album {
                    id: row.get(0)?,
                    name: row.get(1)?,
                    item_count: row.get(2)?,
                })
            })?
            .collect::<SqliteResult<Vec<_>>>()?;
        Ok(albums)
    }

    /// ¿Existe un álbum con ese `id`? Lo usa el comando de agregar para rechazar
    /// con un error claro, en vez de dejar que `INSERT OR IGNORE` se trague la
    /// violación de clave foránea y devuelva «agregué cero» sin decir por qué.
    pub fn album_exists(&self, id: i64) -> SqliteResult<bool> {
        let conn = self.conn.lock().unwrap();
        conn.query_row(
            "SELECT 1 FROM albums WHERE id = ?1",
            params![id],
            |_| Ok(()),
        )
        .optional()
        .map(|found| found.is_some())
    }

    /// Agrega ítems a un álbum, idempotente: la clave primaria compuesta descarta
    /// los que ya estaban (`INSERT OR IGNORE`), así reagregar una selección que ya
    /// contiene miembros no los duplica ni falla. Un `media_id` que no está en el
    /// índice se saltea sin error (el `INSERT … SELECT` no encuentra la fila), sin
    /// arrastrar a los válidos del mismo lote. Devuelve cuántos miembros nuevos
    /// entraron de verdad. Los nuevos se numeran a continuación del último
    /// `position` del álbum, para conservar el orden en que se fueron agregando.
    pub fn add_items_to_album(&self, album_id: i64, media_ids: &[i64]) -> SqliteResult<usize> {
        let mut conn = self.conn.lock().unwrap();
        let tx = conn.transaction()?;
        let mut next_position: i64 = tx.query_row(
            "SELECT COALESCE(MAX(position), 0) FROM album_items WHERE album_id = ?1",
            params![album_id],
            |row| row.get(0),
        )?;
        let mut added = 0;
        {
            // `INSERT … SELECT` filtrando por una fila de `media_items` que exista:
            // un `media_id` que no está en el índice no selecciona nada y se saltea
            // sin error. (`INSERT OR IGNORE` NO se traga una violación de clave
            // foránea: un id fantasma en el lote abortaría la transacción y
            // revertiría también los válidos.) El `OR IGNORE` sigue descartando el
            // duplicado de la clave primaria `(album_id, media_id)`.
            let mut stmt = tx.prepare(
                "INSERT OR IGNORE INTO album_items (album_id, media_id, position) \
                 SELECT ?1, m.id, ?3 FROM media_items m WHERE m.id = ?2",
            )?;
            for &media_id in media_ids {
                next_position += 1;
                added += stmt.execute(params![album_id, media_id, next_position])?;
            }
        }
        tx.commit()?;
        Ok(added)
    }

    /// Quita ítems de un álbum (sólo la membresía; las fotos quedan). Devuelve
    /// cuántos se quitaron; los que no estaban no suman.
    pub fn remove_items_from_album(&self, album_id: i64, media_ids: &[i64]) -> SqliteResult<usize> {
        if media_ids.is_empty() {
            return Ok(0);
        }
        let mut conn = self.conn.lock().unwrap();
        let tx = conn.transaction()?;
        let mut removed = 0;
        {
            let mut stmt =
                tx.prepare("DELETE FROM album_items WHERE album_id = ?1 AND media_id = ?2")?;
            for &media_id in media_ids {
                removed += stmt.execute(params![album_id, media_id])?;
            }
        }
        tx.commit()?;
        Ok(removed)
    }

    /// Los ítems de un álbum, en el orden en que se agregaron (`position`, con el
    /// `media_id` como desempate estable). Devuelve `MediaItem` completos, para
    /// que la vista del álbum los dibuje y los abra como cualquier otra foto.
    pub fn album_items(&self, album_id: i64) -> SqliteResult<Vec<MediaItem>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(&format!(
            "SELECT {MEDIA_COLUMNS_M} FROM album_items ai \
             JOIN media_items m ON m.id = ai.media_id \
             WHERE ai.album_id = ?1 \
             ORDER BY ai.position, ai.media_id"
        ))?;
        let items = stmt
            .query_map(params![album_id], row_to_item)?
            .collect::<SqliteResult<Vec<_>>>()?;
        Ok(items)
    }

    pub fn clear_all(&self) -> SqliteResult<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute("DELETE FROM media_items", [])?;
        Ok(())
    }

    /// Borra del índice las filas sin fecha corregida (`date_precision` nulo) que
    /// además no pertenezcan a ningún álbum ni tengan pertenencia de sidecar
    /// irreconstruible, y devuelve las rutas de las que se conservan. «Limpiar
    /// caché» la usa para no perder las correcciones, los álbumes ni las ediciones:
    /// el reescaneo reconstruye lo borrado y el upsert `ON CONFLICT` no vuelve a
    /// pisar la fecha de las filas fijadas.
    pub fn clear_unpinned(&self) -> SqliteResult<Vec<String>> {
        let conn = self.conn.lock().unwrap();
        // Se conservan, además de las de fecha corregida:
        // - Las filas de algún álbum: con el cascade de `album_items`, borrarlas se
        //   llevaría su membresía, y el reescaneo las re-indexa con un `id` nuevo que
        //   ya no la recupera. Un álbum es una colección manual: limpiar la caché no
        //   debe vaciarlo.
        // - Las filas cuya pertenencia de sidecar (`owned_sidecar_*`) ya NO coincide
        //   con la firma del archivo (`mtime`/`file_size`): son fotos editadas in situ
        //   cuyo `.xmp` quedó estampado con una identidad vieja. El `owned_sidecar` es
        //   el único vínculo que deja reconocer ese sidecar como propio; si se borra,
        //   el reescaneo cae a la firma nueva, lo toma por ajeno y NO puede
        //   reconstruirlo (el backfill exige que el sidecar coincida con el archivo).
        //   Se perderían sus ediciones, puntaje, etiquetas y descripción. Las filas
        //   cuya pertenencia coincide con la firma sí se borran: el reescaneo las
        //   reconstruye tal cual.
        const UNRECOVERABLE_OWNERSHIP: &str = "owned_sidecar_mtime IS NOT NULL \
             AND (owned_sidecar_mtime IS NOT mtime OR owned_sidecar_size IS NOT file_size)";
        let kept = {
            let mut stmt = conn.prepare(&format!(
                "SELECT original_path FROM media_items \
                 WHERE date_precision IS NOT NULL \
                    OR id IN (SELECT media_id FROM album_items) \
                    OR ({UNRECOVERABLE_OWNERSHIP})"
            ))?;
            let rows = stmt.query_map([], |row| row.get::<_, String>(0))?;
            rows.collect::<SqliteResult<Vec<String>>>()?
        };
        conn.execute(
            &format!(
                "DELETE FROM media_items \
                 WHERE date_precision IS NULL \
                   AND id NOT IN (SELECT media_id FROM album_items) \
                   AND NOT ({UNRECOVERABLE_OWNERSHIP})"
            ),
            [],
        )?;
        Ok(kept)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(path: &str, media_type: &str, created_at: &str) -> MediaItem {
        MediaItem {
            id: 0,
            original_path: path.to_string(),
            thumbnail_path: format!("{path}.thumb"),
            media_type: media_type.to_string(),
            created_at: created_at.to_string(),
            file_size: 1,
            rating: None,
            tags: Vec::new(),
            date_precision: None,
            description: None,
        }
    }

    /// Base conocida: hay rutas con la palabra en el nombre pero no en la
    /// carpeta, y al revés, para que cada eje se pruebe por separado.
    fn sembrada() -> Database {
        let db = Database::in_memory().unwrap();
        for it in [
            item(
                "/home/u/Fotos/Vacaciones/playa.jpg",
                "image",
                "2024-03-15 10:00:00",
            ),
            item(
                "/home/u/Fotos/Vacaciones/Playa_Noche.JPG",
                "image",
                "2024-03-15 23:59:59",
            ),
            item(
                "/home/u/Videos/playa-clip.mp4",
                "video",
                "2024-03-16 08:00:00",
            ),
            item("/home/u/playa/cumple.png", "image", "2024-03-10 12:00:00"),
            item(
                "/home/u/Fotos/Cumple/torta.jpg",
                "image",
                "2024-02-01 09:00:00",
            ),
            item(
                "/home/u/Videos/vacaciones.mp4",
                "video",
                "2024-03-20 00:00:00",
            ),
        ] {
            db.insert_or_update_media(&it).unwrap();
        }
        db
    }

    fn nombres(db: &Database, filter: MediaFilter) -> Vec<String> {
        db.search(&filter)
            .unwrap()
            .into_iter()
            .map(|i| i.original_path.rsplit('/').next().unwrap().to_string())
            .collect()
    }

    fn s(v: &str) -> Option<String> {
        Some(v.to_string())
    }

    #[test]
    fn el_filtro_vacio_devuelve_todo_del_mas_nuevo_al_mas_viejo() {
        let r = nombres(&sembrada(), MediaFilter::default());
        assert_eq!(
            r,
            [
                "vacaciones.mp4",
                "playa-clip.mp4",
                "Playa_Noche.JPG",
                "playa.jpg",
                "cumple.png",
                "torta.jpg"
            ]
        );
    }

    #[test]
    fn los_campos_en_blanco_no_filtran() {
        let f = MediaFilter {
            query: s("  "),
            media_type: s(""),
            folder: s("\t"),
            date_from: s(" "),
            date_to: s(""),
            tags: s("  "),
        };
        assert_eq!(nombres(&sembrada(), f).len(), 6);
    }

    #[test]
    fn el_nombre_es_subcadena_y_no_mira_la_carpeta() {
        // "playa" está también en la carpeta /home/u/playa/ (cumple.png): no debe entrar.
        let r = nombres(
            &sembrada(),
            MediaFilter {
                query: s("playa"),
                ..Default::default()
            },
        );
        assert_eq!(r, ["playa-clip.mp4", "Playa_Noche.JPG", "playa.jpg"]);
    }

    #[test]
    fn el_nombre_no_distingue_mayusculas() {
        let db = sembrada();
        let a = nombres(
            &db,
            MediaFilter {
                query: s("PLAYA"),
                ..Default::default()
            },
        );
        let b = nombres(
            &db,
            MediaFilter {
                query: s("noche"),
                ..Default::default()
            },
        );
        assert_eq!(a.len(), 3);
        assert_eq!(b, ["Playa_Noche.JPG"]);
    }

    #[test]
    fn el_nombre_con_espacios_alrededor_se_recorta() {
        let r = nombres(
            &sembrada(),
            MediaFilter {
                query: s("  torta "),
                ..Default::default()
            },
        );
        assert_eq!(r, ["torta.jpg"]);
    }

    #[test]
    fn el_nombre_sin_coincidencias_devuelve_vacio() {
        let r = nombres(
            &sembrada(),
            MediaFilter {
                query: s("inexistente"),
                ..Default::default()
            },
        );
        assert!(r.is_empty());
    }

    #[test]
    fn la_carpeta_filtra_por_directorio_y_no_por_nombre() {
        // "vacaciones" es nombre de vacaciones.mp4 (en /Videos/): sólo cuentan
        // los archivos dentro de la carpeta Vacaciones.
        let db = sembrada();
        let r = nombres(
            &db,
            MediaFilter {
                folder: s("vacaciones"),
                ..Default::default()
            },
        );
        assert_eq!(r, ["Playa_Noche.JPG", "playa.jpg"]);
        let v = nombres(
            &db,
            MediaFilter {
                folder: s("/videos"),
                ..Default::default()
            },
        );
        assert_eq!(v, ["vacaciones.mp4", "playa-clip.mp4"]);
    }

    #[test]
    fn la_carpeta_no_confunde_el_nombre_del_archivo_con_el_directorio() {
        // "torta" sólo existe como nombre de archivo.
        let r = nombres(
            &sembrada(),
            MediaFilter {
                folder: s("torta"),
                ..Default::default()
            },
        );
        assert!(r.is_empty());
    }

    #[test]
    fn el_tipo_separa_imagenes_de_videos() {
        let db = sembrada();
        let v = nombres(
            &db,
            MediaFilter {
                media_type: s("video"),
                ..Default::default()
            },
        );
        assert_eq!(v, ["vacaciones.mp4", "playa-clip.mp4"]);
        let i = nombres(
            &db,
            MediaFilter {
                media_type: s("image"),
                ..Default::default()
            },
        );
        assert_eq!(i.len(), 4);
        assert!(!i.iter().any(|n| n.ends_with(".mp4")));
    }

    #[test]
    fn la_fecha_desde_incluye_ese_dia() {
        let r = nombres(
            &sembrada(),
            MediaFilter {
                date_from: s("2024-03-16"),
                ..Default::default()
            },
        );
        assert_eq!(r, ["vacaciones.mp4", "playa-clip.mp4"]);
    }

    #[test]
    fn la_fecha_hasta_incluye_todo_ese_dia_aunque_la_hora_sea_tarde() {
        // Playa_Noche.JPG es del 15 a las 23:59:59: debe entrar con hasta = 15.
        let r = nombres(
            &sembrada(),
            MediaFilter {
                date_to: s("2024-03-15"),
                ..Default::default()
            },
        );
        assert_eq!(
            r,
            ["Playa_Noche.JPG", "playa.jpg", "cumple.png", "torta.jpg"]
        );
    }

    #[test]
    fn el_rango_de_fechas_es_inclusive_en_los_dos_extremos() {
        let f = MediaFilter {
            date_from: s("2024-03-10"),
            date_to: s("2024-03-16"),
            ..Default::default()
        };
        let r = nombres(&sembrada(), f);
        assert_eq!(
            r,
            [
                "playa-clip.mp4",
                "Playa_Noche.JPG",
                "playa.jpg",
                "cumple.png"
            ]
        );
    }

    #[test]
    fn un_rango_de_un_solo_dia_trae_ese_dia() {
        let f = MediaFilter {
            date_from: s("2024-03-20"),
            date_to: s("2024-03-20"),
            ..Default::default()
        };
        assert_eq!(nombres(&sembrada(), f), ["vacaciones.mp4"]);
    }

    #[test]
    fn un_rango_invertido_no_devuelve_nada() {
        let f = MediaFilter {
            date_from: s("2024-04-01"),
            date_to: s("2024-01-01"),
            ..Default::default()
        };
        assert!(nombres(&sembrada(), f).is_empty());
    }

    #[test]
    fn los_ejes_se_combinan_con_y() {
        let db = sembrada();
        let f = MediaFilter {
            query: s("playa"),
            media_type: s("image"),
            date_from: s("2024-03-15"),
            date_to: s("2024-03-15"),
            ..Default::default()
        };
        assert_eq!(nombres(&db, f), ["Playa_Noche.JPG", "playa.jpg"]);

        let g = MediaFilter {
            query: s("playa"),
            folder: s("videos"),
            media_type: s("video"),
            ..Default::default()
        };
        assert_eq!(nombres(&db, g), ["playa-clip.mp4"]);

        let h = MediaFilter {
            query: s("playa"),
            media_type: s("video"),
            date_to: s("2024-03-01"),
            ..Default::default()
        };
        assert!(nombres(&db, h).is_empty());
    }

    #[test]
    fn el_guion_bajo_del_nombre_se_busca_literal() {
        // `_` es comodín en LIKE: "a_b" no debería traer "playa-clip".
        let r = nombres(
            &sembrada(),
            MediaFilter {
                query: s("playa_clip"),
                ..Default::default()
            },
        );
        assert!(r.is_empty(), "el guion bajo se tomó como comodín: {r:?}");
    }

    #[test]
    fn el_porcentaje_del_nombre_se_busca_literal() {
        let r = nombres(
            &sembrada(),
            MediaFilter {
                query: s("%"),
                ..Default::default()
            },
        );
        assert!(r.is_empty(), "el porcentaje se tomó como comodín: {r:?}");
    }

    fn con_acentos() -> Database {
        let db = Database::in_memory().unwrap();
        for it in [
            item("/fotos/ÁRBOL.jpg", "image", "2024-05-01 10:00:00"),
            item("/Fotografías/sol.jpg", "image", "2024-05-02 10:00:00"),
            item("/otras/luna.jpg", "image", "2024-05-03 10:00:00"),
            item("/ÁLBUMES/mar.jpg", "image", "2024-05-04 10:00:00"),
        ] {
            db.insert_or_update_media(&it).unwrap();
        }
        db
    }

    #[test]
    fn el_nombre_con_acento_se_encuentra_en_minusculas_y_mayusculas() {
        let db = con_acentos();
        for q in ["árbol", "ÁRBOL", "Árbol"] {
            let r = nombres(
                &db,
                MediaFilter {
                    query: s(q),
                    ..Default::default()
                },
            );
            assert_eq!(r, ["ÁRBOL.jpg"], "con la búsqueda {q:?}");
        }
    }

    #[test]
    fn la_carpeta_con_acento_se_encuentra_sin_importar_mayusculas() {
        let db = con_acentos();
        for q in ["fotografías", "FOTOGRAFÍAS"] {
            let r = nombres(
                &db,
                MediaFilter {
                    folder: s(q),
                    ..Default::default()
                },
            );
            assert_eq!(r, ["sol.jpg"], "con la carpeta {q:?}");
        }
        let r = nombres(
            &db,
            MediaFilter {
                folder: s("álbumes"),
                ..Default::default()
            },
        );
        assert_eq!(r, ["mar.jpg"], "carpeta en mayúsculas acentuadas");
    }

    #[test]
    fn las_carpetas_distintas_salen_ordenadas_sin_repetir_ni_nombre_de_archivo() {
        let db = Database::in_memory().unwrap();
        for it in [
            item("/home/u/Videos/b.mp4", "video", "2024-01-01 00:00:00"),
            item("/home/u/Fotos/a.jpg", "image", "2024-01-02 00:00:00"),
            item("/home/u/Fotos/c.jpg", "image", "2024-01-03 00:00:00"),
            item("/home/u/Fotos/Viajes/d.jpg", "image", "2024-01-04 00:00:00"),
            item("/home/u/Videos/e.mp4", "video", "2024-01-05 00:00:00"),
            item("sin-carpeta.jpg", "image", "2024-01-06 00:00:00"),
        ] {
            db.insert_or_update_media(&it).unwrap();
        }
        let r = db.distinct_folders().unwrap();
        assert_eq!(
            r,
            ["/home/u/Fotos/", "/home/u/Fotos/Viajes/", "/home/u/Videos/"]
        );
    }

    #[test]
    fn sin_ningun_elemento_no_hay_carpetas() {
        assert!(Database::in_memory()
            .unwrap()
            .distinct_folders()
            .unwrap()
            .is_empty());
    }

    // ── Puntaje y etiquetas (sidecar XMP, #60) ────────────────────────────────

    const RUTA: &str = "/home/u/Fotos/playa.jpg";

    fn con_metadata(rating: Option<u8>, tags: &[&str]) -> MediaItem {
        MediaItem {
            rating,
            tags: tags.iter().map(|t| t.to_string()).collect(),
            ..item(RUTA, "image", "2024-03-15 10:00:00")
        }
    }

    fn una_imagen() -> Database {
        let db = Database::in_memory().unwrap();
        db.insert_or_update_media(&item(RUTA, "image", "2024-03-15 10:00:00"))
            .unwrap();
        db
    }

    fn tags(v: &[&str]) -> Vec<String> {
        v.iter().map(|t| t.to_string()).collect()
    }

    #[test]
    fn una_imagen_nueva_sin_sidecar_no_tiene_puntaje_ni_tags() {
        let it = una_imagen().get_by_path(RUTA).unwrap().unwrap();
        assert_eq!(it.rating, None);
        assert!(it.tags.is_empty());
    }

    #[test]
    fn el_puntaje_y_los_tags_del_alta_se_leen_de_vuelta() {
        let db = Database::in_memory().unwrap();
        db.insert_or_update_media(&con_metadata(Some(4), &["Playa", "Familia"]))
            .unwrap();
        let it = db.get_by_path(RUTA).unwrap().unwrap();
        assert_eq!(it.rating, Some(4));
        assert_eq!(it.tags, tags(&["Playa", "Familia"]));
    }

    #[test]
    fn crear_las_tablas_dos_veces_no_rompe_ni_pierde_filas() {
        let db = una_imagen();
        db.set_rating(RUTA, Some(3)).unwrap();
        db.init_tables().unwrap();
        db.init_tables().unwrap();
        assert_eq!(db.count().unwrap(), 1);
        assert_eq!(db.get_by_path(RUTA).unwrap().unwrap().rating, Some(3));
    }

    #[test]
    fn una_base_vieja_sin_las_columnas_se_migra_y_conserva_sus_filas() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE media_items (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                original_path TEXT NOT NULL UNIQUE,
                thumbnail_path TEXT NOT NULL,
                media_type TEXT NOT NULL,
                created_at TEXT NOT NULL,
                file_size INTEGER NOT NULL,
                indexed_at DATETIME DEFAULT CURRENT_TIMESTAMP
            );
            INSERT INTO media_items (original_path, thumbnail_path, media_type, created_at, file_size)
            VALUES ('/vieja.jpg', '/vieja.thumb', 'image', '2023-01-01 00:00:00', 7);",
        )
        .unwrap();

        let db = Database::from_connection(conn).unwrap();

        let vieja = db.get_by_path("/vieja.jpg").unwrap().unwrap();
        assert_eq!(vieja.file_size, 7);
        assert_eq!(vieja.rating, None);
        assert!(vieja.tags.is_empty());
        // Y ya se puede puntuar y etiquetar.
        db.set_rating("/vieja.jpg", Some(5)).unwrap();
        db.set_tags("/vieja.jpg", &tags(&["viejo"])).unwrap();
        let vieja = db.get_by_path("/vieja.jpg").unwrap().unwrap();
        assert_eq!(vieja.rating, Some(5));
        assert_eq!(vieja.tags, tags(&["viejo"]));
    }

    #[test]
    fn reindexar_sin_sidecar_no_pisa_el_puntaje_ni_los_tags() {
        let db = una_imagen();
        db.set_rating(RUTA, Some(4)).unwrap();
        db.set_tags(RUTA, &tags(&["Playa", "Familia"])).unwrap();

        // Lo que hace el scanner cuando la imagen no tiene sidecar.
        db.insert_or_update_media(&item(RUTA, "image", "2024-03-15 10:00:00"))
            .unwrap();

        let it = db.get_by_path(RUTA).unwrap().unwrap();
        assert_eq!(it.rating, Some(4));
        assert_eq!(it.tags, tags(&["Playa", "Familia"]));
    }

    #[test]
    fn reindexar_conserva_el_id_y_no_duplica_la_fila() {
        let db = una_imagen();
        let antes = db.get_by_path(RUTA).unwrap().unwrap().id;
        db.insert_or_update_media(&item(RUTA, "image", "2024-03-15 10:00:00"))
            .unwrap();
        assert_eq!(db.count().unwrap(), 1);
        assert_eq!(db.get_by_path(RUTA).unwrap().unwrap().id, antes);
    }

    #[test]
    fn reindexar_actualiza_el_resto_de_los_campos() {
        let db = una_imagen();
        let mut nuevo = item(RUTA, "image", "2025-01-01 00:00:00");
        nuevo.thumbnail_path = "/otra.thumb".into();
        nuevo.file_size = 99;
        db.insert_or_update_media(&nuevo).unwrap();

        let it = db.get_by_path(RUTA).unwrap().unwrap();
        assert_eq!(it.created_at, "2025-01-01 00:00:00");
        assert_eq!(it.thumbnail_path, "/otra.thumb");
    }

    #[test]
    fn reindexar_no_adelanta_el_tamano_de_una_fila_existente() {
        let db = una_imagen();
        let antes = db.get_by_path(RUTA).unwrap().unwrap().file_size;
        let mut nuevo = item(RUTA, "image", "2025-01-01 00:00:00");
        nuevo.file_size = 99;
        db.insert_or_update_media(&nuevo).unwrap();

        // El tamaño es la mitad de la firma y lo avanza sólo set_signature.
        assert_eq!(db.get_by_path(RUTA).unwrap().unwrap().file_size, antes);
    }

    #[test]
    fn un_alta_nueva_si_guarda_el_tamano() {
        let db = Database::in_memory().unwrap();
        let mut nuevo = item("/nueva.jpg", "image", "2025-01-01 00:00:00");
        nuevo.file_size = 99;
        db.insert_or_update_media(&nuevo).unwrap();

        assert_eq!(db.get_by_path("/nueva.jpg").unwrap().unwrap().file_size, 99);
    }

    #[test]
    fn reindexar_no_adelanta_la_firma_hasta_set_signature() {
        let db = Database::in_memory().unwrap();
        db.insert_or_update_media(&item("/a.jpg", "image", "2024-01-01 10:00:00"))
            .unwrap();
        db.set_signature("/a.jpg", 111, 10).unwrap();

        // Reprocesado que reinserta con el tamaño nuevo y luego falla antes de
        // guardar la firma: ni el mtime ni el tamaño deben avanzar.
        let mut nuevo = item("/a.jpg", "image", "2024-01-01 10:00:00");
        nuevo.file_size = 20;
        db.insert_or_update_media(&nuevo).unwrap();
        let (fila, mtime) = db.entry_with_mtime("/a.jpg").unwrap().unwrap();
        assert_eq!(mtime, Some(111));
        assert_eq!(fila.file_size, 10);

        // Recién set_signature, como último paso, adelanta las dos mitades.
        db.set_signature("/a.jpg", 222, 20).unwrap();
        let (fila, mtime) = db.entry_with_mtime("/a.jpg").unwrap().unwrap();
        assert_eq!(mtime, Some(222));
        assert_eq!(fila.file_size, 20);
    }

    #[test]
    fn reindexar_con_sidecar_actualiza_el_puntaje_y_los_tags() {
        let db = una_imagen();
        db.set_rating(RUTA, Some(1)).unwrap();
        db.set_tags(RUTA, &tags(&["viejo"])).unwrap();

        db.insert_or_update_media(&con_metadata(Some(5), &["nuevo"]))
            .unwrap();

        let it = db.get_by_path(RUTA).unwrap().unwrap();
        assert_eq!(it.rating, Some(5));
        assert_eq!(it.tags, tags(&["nuevo"]));
    }

    #[test]
    fn set_rating_none_limpia_el_puntaje() {
        let db = una_imagen();
        db.set_rating(RUTA, Some(3)).unwrap();
        db.set_rating(RUTA, None).unwrap();
        assert_eq!(db.get_by_path(RUTA).unwrap().unwrap().rating, None);
    }

    #[test]
    fn un_puntaje_cero_explicito_no_es_sin_puntaje() {
        let db = una_imagen();
        db.set_rating(RUTA, Some(0)).unwrap();
        assert_eq!(db.get_by_path(RUTA).unwrap().unwrap().rating, Some(0));
    }

    #[test]
    fn set_tags_vacio_limpia_los_tags() {
        let db = una_imagen();
        db.set_tags(RUTA, &tags(&["a", "b"])).unwrap();
        db.set_tags(RUTA, &[]).unwrap();
        assert!(db.get_by_path(RUTA).unwrap().unwrap().tags.is_empty());
    }

    #[test]
    fn fijar_el_puntaje_no_borra_los_tags_y_al_reves() {
        let db = una_imagen();
        db.set_tags(RUTA, &tags(&["Playa"])).unwrap();
        db.set_rating(RUTA, Some(2)).unwrap();
        let it = db.get_by_path(RUTA).unwrap().unwrap();
        assert_eq!((it.rating, it.tags), (Some(2), tags(&["Playa"])));

        db.set_tags(RUTA, &tags(&["Familia"])).unwrap();
        let it = db.get_by_path(RUTA).unwrap().unwrap();
        assert_eq!((it.rating, it.tags), (Some(2), tags(&["Familia"])));
    }

    #[test]
    fn set_rating_y_set_tags_sobre_una_ruta_desconocida_no_hacen_nada() {
        let db = una_imagen();
        db.set_rating("/no-esta.jpg", Some(5)).unwrap();
        db.set_tags("/no-esta.jpg", &tags(&["x"])).unwrap();
        assert_eq!(db.count().unwrap(), 1);
        assert!(db.get_by_path("/no-esta.jpg").unwrap().is_none());
    }

    #[test]
    fn los_tags_con_acentos_comillas_y_simbolos_sobreviven_a_la_columna_json() {
        let db = una_imagen();
        let raros = tags(&["Cumpleaños", "dijo \"hola\"", "a&b <c>", "uno,dos", "日本"]);
        db.set_tags(RUTA, &raros).unwrap();
        assert_eq!(db.get_by_path(RUTA).unwrap().unwrap().tags, raros);
    }

    #[test]
    fn la_busqueda_devuelve_el_puntaje_y_los_tags() {
        let db = sembrada();
        db.set_rating("/home/u/Fotos/Vacaciones/playa.jpg", Some(5))
            .unwrap();
        db.set_tags("/home/u/Fotos/Vacaciones/playa.jpg", &tags(&["Verano"]))
            .unwrap();

        let todos = db.search(&MediaFilter::default()).unwrap();
        let playa = todos
            .iter()
            .find(|i| i.original_path == "/home/u/Fotos/Vacaciones/playa.jpg")
            .unwrap();
        assert_eq!(playa.rating, Some(5));
        assert_eq!(playa.tags, tags(&["Verano"]));
        // Las demás siguen sin nada.
        let sin = todos.iter().filter(|i| i.rating.is_none()).count();
        assert_eq!(sin, todos.len() - 1);
    }

    #[test]
    fn un_json_de_tags_corrupto_o_un_puntaje_fuera_de_rango_se_leen_como_vacios() {
        let db = una_imagen();
        db.conn
            .lock()
            .unwrap()
            .execute(
                "UPDATE media_items SET tags = 'no es json', rating = 9 WHERE original_path = ?1",
                params![RUTA],
            )
            .unwrap();
        let it = db.get_by_path(RUTA).unwrap().unwrap();
        assert!(it.tags.is_empty());
        assert_eq!(it.rating, None);
    }

    // ── Duplicados (hash perceptual, #63) ─────────────────────────────────────

    /// Inserta una imagen y le fija el hash; devuelve su id.
    fn con_hash(db: &Database, path: &str, created_at: &str, hash: u64) -> i64 {
        db.insert_or_update_media(&item(path, "image", created_at))
            .unwrap();
        db.set_phash(path, hash).unwrap();
        db.get_by_path(path).unwrap().unwrap().id
    }

    fn rutas(grupos: &[Vec<MediaItem>]) -> Vec<Vec<String>> {
        grupos
            .iter()
            .map(|g| g.iter().map(|i| i.original_path.clone()).collect())
            .collect()
    }

    const LEJOS: u64 = 0xFFFF_FFFF_FFFF_FFFF;

    #[test]
    fn las_fotos_con_hash_cercano_forman_un_grupo_y_la_lejana_queda_afuera() {
        let db = Database::in_memory().unwrap();
        con_hash(&db, "/a.jpg", "2024-01-01 10:00:00", 0);
        con_hash(&db, "/b.jpg", "2024-01-02 10:00:00", 0b11);
        con_hash(&db, "/c.jpg", "2024-01-03 10:00:00", LEJOS);

        let grupos = db.duplicate_groups(phash::DEFAULT_THRESHOLD).unwrap();

        assert_eq!(grupos.len(), 1);
        let mut en_grupo = rutas(&grupos).remove(0);
        en_grupo.sort();
        assert_eq!(en_grupo, vec!["/a.jpg", "/b.jpg"]);
    }

    #[test]
    fn un_hash_con_el_bit_alto_prendido_sobrevive_al_guardado() {
        // `u64` se guarda como `i64`: un hash por encima de i64::MAX tiene que
        // volver igual y agruparse con su gemelo.
        let db = Database::in_memory().unwrap();
        con_hash(&db, "/a.jpg", "2024-01-01 10:00:00", LEJOS);
        con_hash(&db, "/b.jpg", "2024-01-02 10:00:00", LEJOS - 1);

        let grupos = db.duplicate_groups(1).unwrap();

        assert_eq!(grupos.len(), 1);
        assert_eq!(grupos[0].len(), 2);
    }

    #[test]
    fn las_filas_sin_hash_no_entran_en_ningun_grupo() {
        let db = Database::in_memory().unwrap();
        con_hash(&db, "/a.jpg", "2024-01-01 10:00:00", 0);
        // Misma "foto" pero sin hash calculado (NULL): no se puede comparar.
        db.insert_or_update_media(&item("/sin-hash.jpg", "image", "2024-01-02 10:00:00"))
            .unwrap();
        db.insert_or_update_media(&item("/sin-hash-2.jpg", "image", "2024-01-03 10:00:00"))
            .unwrap();

        assert!(db
            .duplicate_groups(phash::DEFAULT_THRESHOLD)
            .unwrap()
            .is_empty());
    }

    #[test]
    fn sin_parejas_no_hay_grupos() {
        let db = Database::in_memory().unwrap();
        con_hash(&db, "/a.jpg", "2024-01-01 10:00:00", 0);
        con_hash(&db, "/b.jpg", "2024-01-02 10:00:00", LEJOS);
        assert!(db
            .duplicate_groups(phash::DEFAULT_THRESHOLD)
            .unwrap()
            .is_empty());
        assert!(Database::in_memory()
            .unwrap()
            .duplicate_groups(phash::DEFAULT_THRESHOLD)
            .unwrap()
            .is_empty());
    }

    #[test]
    fn dentro_de_un_grupo_la_mas_nueva_va_primero() {
        let db = Database::in_memory().unwrap();
        // Ids crecientes en el orden de alta, fechas desordenadas a propósito.
        con_hash(&db, "/media.jpg", "2024-03-01 10:00:00", 0);
        con_hash(&db, "/vieja.jpg", "2023-01-01 10:00:00", 1);
        con_hash(&db, "/nueva.jpg", "2025-06-01 10:00:00", 2);

        let grupos = db.duplicate_groups(phash::DEFAULT_THRESHOLD).unwrap();

        assert_eq!(
            rutas(&grupos),
            vec![vec!["/nueva.jpg", "/media.jpg", "/vieja.jpg"]]
        );
    }

    #[test]
    fn los_grupos_devuelven_la_fila_completa() {
        let db = Database::in_memory().unwrap();
        con_hash(&db, "/a.jpg", "2024-01-01 10:00:00", 0);
        con_hash(&db, "/b.jpg", "2024-01-02 10:00:00", 0);
        db.set_rating("/a.jpg", Some(4)).unwrap();

        let grupos = db.duplicate_groups(0).unwrap();
        let a = grupos[0]
            .iter()
            .find(|i| i.original_path == "/a.jpg")
            .unwrap();

        assert_eq!(a.rating, Some(4));
        assert_eq!(a.thumbnail_path, "/a.jpg.thumb");
        assert_eq!(a.media_type, "image");
    }

    #[test]
    fn el_umbral_decide_quien_se_agrupa() {
        let db = Database::in_memory().unwrap();
        con_hash(&db, "/a.jpg", "2024-01-01 10:00:00", 0);
        con_hash(&db, "/b.jpg", "2024-01-02 10:00:00", 0b1111); // 4 bits

        assert_eq!(db.duplicate_groups(4).unwrap().len(), 1);
        assert!(db.duplicate_groups(3).unwrap().is_empty());
    }

    #[test]
    fn dos_grupos_separados_salen_como_dos() {
        let db = Database::in_memory().unwrap();
        con_hash(&db, "/a1.jpg", "2024-01-01 10:00:00", 0);
        con_hash(&db, "/a2.jpg", "2024-01-02 10:00:00", 1);
        con_hash(&db, "/b1.jpg", "2024-01-03 10:00:00", LEJOS);
        con_hash(&db, "/b2.jpg", "2024-01-04 10:00:00", LEJOS - 1);

        assert_eq!(
            db.duplicate_groups(phash::DEFAULT_THRESHOLD).unwrap().len(),
            2
        );
    }

    #[test]
    fn fijar_el_hash_de_una_ruta_desconocida_no_rompe_ni_crea_filas() {
        let db = Database::in_memory().unwrap();
        db.set_phash("/no-esta.jpg", 42).unwrap();
        assert_eq!(db.count().unwrap(), 0);
    }

    #[test]
    fn quitar_por_ruta_borra_esa_fila_y_deja_las_demas() {
        let db = Database::in_memory().unwrap();
        con_hash(&db, "/a.jpg", "2024-01-01 10:00:00", 0);
        con_hash(&db, "/b.jpg", "2024-01-02 10:00:00", 0);
        con_hash(&db, "/c.jpg", "2024-01-03 10:00:00", 0);

        db.remove_by_path("/b.jpg").unwrap();

        assert_eq!(db.count().unwrap(), 2);
        assert!(db.get_by_path("/b.jpg").unwrap().is_none());
        assert!(db.get_by_path("/a.jpg").unwrap().is_some());
        assert!(db.get_by_path("/c.jpg").unwrap().is_some());
    }

    #[test]
    fn quitar_una_ruta_inexistente_no_rompe_ni_toca_nada() {
        let db = una_imagen();
        db.remove_by_path("/no-esta.jpg").unwrap();
        assert_eq!(db.count().unwrap(), 1);
    }

    #[test]
    fn al_quitar_una_foto_su_grupo_deja_de_serlo() {
        let db = Database::in_memory().unwrap();
        con_hash(&db, "/a.jpg", "2024-01-01 10:00:00", 0);
        con_hash(&db, "/b.jpg", "2024-01-02 10:00:00", 0);
        assert_eq!(db.duplicate_groups(0).unwrap().len(), 1);

        db.remove_by_path("/a.jpg").unwrap();

        assert!(db.duplicate_groups(0).unwrap().is_empty());
    }

    #[test]
    fn una_base_vieja_sin_la_columna_phash_se_migra_y_conserva_sus_filas() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE media_items (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                original_path TEXT NOT NULL UNIQUE,
                thumbnail_path TEXT NOT NULL,
                media_type TEXT NOT NULL,
                created_at TEXT NOT NULL,
                file_size INTEGER NOT NULL,
                indexed_at DATETIME DEFAULT CURRENT_TIMESTAMP
            );
            INSERT INTO media_items (original_path, thumbnail_path, media_type, created_at, file_size)
            VALUES ('/vieja.jpg', '/vieja.thumb', 'image', '2023-01-01 00:00:00', 7);
            INSERT INTO media_items (original_path, thumbnail_path, media_type, created_at, file_size)
            VALUES ('/vieja-2.jpg', '/vieja-2.thumb', 'image', '2023-01-02 00:00:00', 8);",
        )
        .unwrap();

        let db = Database::from_connection(conn).unwrap();

        // Las filas viejas siguen y no tienen hash: no forman grupo todavía.
        assert_eq!(db.count().unwrap(), 2);
        assert_eq!(db.get_by_path("/vieja.jpg").unwrap().unwrap().file_size, 7);
        assert!(db.duplicate_groups(0).unwrap().is_empty());

        // Y la columna nueva ya se puede usar.
        db.set_phash("/vieja.jpg", 5).unwrap();
        db.set_phash("/vieja-2.jpg", 5).unwrap();
        assert_eq!(db.duplicate_groups(0).unwrap().len(), 1);
    }

    #[test]
    fn migrar_dos_veces_la_columna_phash_no_rompe_ni_borra_el_hash() {
        let db = Database::in_memory().unwrap();
        con_hash(&db, "/a.jpg", "2024-01-01 10:00:00", 9);
        con_hash(&db, "/b.jpg", "2024-01-02 10:00:00", 9);
        db.init_tables().unwrap();
        db.init_tables().unwrap();
        assert_eq!(db.duplicate_groups(0).unwrap().len(), 1);
    }

    #[test]
    fn reindexar_una_foto_no_pierde_su_hash() {
        let db = Database::in_memory().unwrap();
        con_hash(&db, "/a.jpg", "2024-01-01 10:00:00", 0);
        con_hash(&db, "/b.jpg", "2024-01-02 10:00:00", 0);

        db.insert_or_update_media(&item("/a.jpg", "image", "2024-01-01 10:00:00"))
            .unwrap();

        assert_eq!(db.duplicate_groups(0).unwrap().len(), 1);
    }

    #[test]
    fn las_imagenes_sin_hash_se_listan_y_los_videos_y_las_hasheadas_no() {
        let db = Database::in_memory().unwrap();
        con_hash(&db, "/con-hash.jpg", "2024-01-01 10:00:00", 5);
        db.insert_or_update_media(&item("/sin-hash.jpg", "image", "2024-01-02 10:00:00"))
            .unwrap();
        db.insert_or_update_media(&item("/video.mp4", "video", "2024-01-03 10:00:00"))
            .unwrap();

        assert_eq!(db.images_missing_phash().unwrap(), vec!["/sin-hash.jpg"]);
    }

    #[test]
    fn una_base_sin_imagenes_pendientes_devuelve_vacio() {
        let db = Database::in_memory().unwrap();
        assert!(db.images_missing_phash().unwrap().is_empty());
        con_hash(&db, "/a.jpg", "2024-01-01 10:00:00", 5);
        assert!(db.images_missing_phash().unwrap().is_empty());
    }

    fn punto(lat: f64, lon: f64) -> Option<Coordinates> {
        Some(Coordinates { lat, lon })
    }

    #[test]
    fn las_coordenadas_guardadas_se_leen_de_vuelta_en_el_mapa() {
        let db = Database::in_memory().unwrap();
        db.insert_or_update_media(&item("/a.jpg", "image", "2024-01-01 10:00:00"))
            .unwrap();
        db.set_coordinates("/a.jpg", punto(-34.6037, -58.3816))
            .unwrap();

        let mapa = db.geolocated().unwrap();
        assert_eq!(mapa.len(), 1);
        assert_eq!(mapa[0].item.original_path, "/a.jpg");
        assert_eq!(mapa[0].lat, -34.6037);
        assert_eq!(mapa[0].lon, -58.3816);
    }

    #[test]
    fn el_mapa_deja_afuera_las_fotos_sin_coordenadas_y_los_videos() {
        let db = Database::in_memory().unwrap();
        db.insert_or_update_media(&item("/con.jpg", "image", "2024-01-01 10:00:00"))
            .unwrap();
        db.insert_or_update_media(&item("/sin.jpg", "image", "2024-01-02 10:00:00"))
            .unwrap();
        db.insert_or_update_media(&item("/nueva.jpg", "image", "2024-01-03 10:00:00"))
            .unwrap();
        db.insert_or_update_media(&item("/video.mp4", "video", "2024-01-04 10:00:00"))
            .unwrap();
        db.set_coordinates("/con.jpg", punto(1.0, 2.0)).unwrap();
        db.set_coordinates("/sin.jpg", None).unwrap();

        let rutas: Vec<String> = db
            .geolocated()
            .unwrap()
            .into_iter()
            .map(|g| g.item.original_path)
            .collect();
        assert_eq!(rutas, vec!["/con.jpg"]);
    }

    #[test]
    fn el_mapa_ordena_de_la_foto_mas_nueva_a_la_mas_vieja() {
        let db = Database::in_memory().unwrap();
        for (ruta, fecha) in [
            ("/vieja.jpg", "2020-01-01 10:00:00"),
            ("/nueva.jpg", "2024-06-01 10:00:00"),
            ("/media.jpg", "2022-03-01 10:00:00"),
        ] {
            db.insert_or_update_media(&item(ruta, "image", fecha))
                .unwrap();
            db.set_coordinates(ruta, punto(10.0, 20.0)).unwrap();
        }

        let rutas: Vec<String> = db
            .geolocated()
            .unwrap()
            .into_iter()
            .map(|g| g.item.original_path)
            .collect();
        assert_eq!(rutas, vec!["/nueva.jpg", "/media.jpg", "/vieja.jpg"]);
    }

    #[test]
    fn una_foto_geolocalizada_se_serializa_con_lat_y_lon_al_lado_del_item() {
        let db = Database::in_memory().unwrap();
        db.insert_or_update_media(&item("/a.jpg", "image", "2024-01-01 10:00:00"))
            .unwrap();
        db.set_coordinates("/a.jpg", punto(-1.5, 2.5)).unwrap();

        let json = serde_json::to_value(&db.geolocated().unwrap()[0]).unwrap();
        assert_eq!(json["lat"], -1.5);
        assert_eq!(json["lon"], 2.5);
        assert_eq!(json["original_path"], "/a.jpg");
    }

    #[test]
    fn las_imagenes_sin_comprobar_se_listan_y_dejan_de_listarse_al_guardar() {
        let db = Database::in_memory().unwrap();
        db.insert_or_update_media(&item("/a.jpg", "image", "2024-01-01 10:00:00"))
            .unwrap();
        db.insert_or_update_media(&item("/b.jpg", "image", "2024-01-02 10:00:00"))
            .unwrap();
        db.insert_or_update_media(&item("/video.mp4", "video", "2024-01-03 10:00:00"))
            .unwrap();

        let mut pendientes = db.images_missing_gps().unwrap();
        pendientes.sort();
        assert_eq!(pendientes, vec!["/a.jpg", "/b.jpg"]);

        db.set_coordinates("/a.jpg", punto(1.0, 2.0)).unwrap();
        // Sin ubicación también cuenta como comprobada.
        db.set_coordinates("/b.jpg", None).unwrap();
        assert!(db.images_missing_gps().unwrap().is_empty());
    }

    #[test]
    fn guardar_coordenadas_de_una_ruta_desconocida_no_rompe_ni_crea_filas() {
        let db = Database::in_memory().unwrap();
        db.set_coordinates("/no-esta.jpg", punto(1.0, 2.0)).unwrap();
        assert_eq!(db.count().unwrap(), 0);
        assert!(db.geolocated().unwrap().is_empty());
    }

    #[test]
    fn reindexar_una_foto_no_pierde_su_ubicacion() {
        let db = Database::in_memory().unwrap();
        db.insert_or_update_media(&item("/a.jpg", "image", "2024-01-01 10:00:00"))
            .unwrap();
        db.set_coordinates("/a.jpg", punto(3.0, 4.0)).unwrap();

        db.insert_or_update_media(&item("/a.jpg", "image", "2024-01-01 10:00:00"))
            .unwrap();

        assert_eq!(db.geolocated().unwrap().len(), 1);
        assert!(db.images_missing_gps().unwrap().is_empty());
    }

    #[test]
    fn migrar_dos_veces_las_columnas_de_gps_no_rompe_ni_borra_la_ubicacion() {
        let db = Database::in_memory().unwrap();
        db.insert_or_update_media(&item("/a.jpg", "image", "2024-01-01 10:00:00"))
            .unwrap();
        db.set_coordinates("/a.jpg", punto(5.0, 6.0)).unwrap();
        db.init_tables().unwrap();
        db.init_tables().unwrap();
        let mapa = db.geolocated().unwrap();
        assert_eq!(mapa.len(), 1);
        assert_eq!(mapa[0].lat, 5.0);
    }

    #[test]
    fn una_base_vieja_sin_las_columnas_de_gps_se_migra_y_conserva_sus_filas() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE media_items (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                original_path TEXT NOT NULL UNIQUE,
                thumbnail_path TEXT NOT NULL,
                media_type TEXT NOT NULL,
                created_at TEXT NOT NULL,
                file_size INTEGER NOT NULL,
                indexed_at DATETIME DEFAULT CURRENT_TIMESTAMP
            );
            INSERT INTO media_items (original_path, thumbnail_path, media_type, created_at, file_size)
            VALUES ('/vieja.jpg', '/vieja.thumb', 'image', '2023-01-01 00:00:00', 7);",
        )
        .unwrap();

        let db = Database::from_connection(conn).unwrap();

        // La fila vieja sigue, sin ubicación y pendiente de comprobar.
        assert_eq!(db.count().unwrap(), 1);
        assert_eq!(db.get_by_path("/vieja.jpg").unwrap().unwrap().file_size, 7);
        assert!(db.geolocated().unwrap().is_empty());
        assert_eq!(db.images_missing_gps().unwrap(), vec!["/vieja.jpg"]);

        // Y las columnas nuevas ya se pueden usar.
        db.set_coordinates("/vieja.jpg", punto(7.0, 8.0)).unwrap();
        assert_eq!(db.geolocated().unwrap().len(), 1);
    }

    // --- Firma del archivo (mtime + size) -----------------------------------

    #[test]
    fn entry_with_mtime_es_none_si_la_ruta_no_esta_indexada() {
        let db = Database::in_memory().unwrap();
        assert!(db.entry_with_mtime("/no-esta.jpg").unwrap().is_none());
    }

    #[test]
    fn entry_with_mtime_devuelve_la_fila_y_su_mtime_guardado() {
        let db = Database::in_memory().unwrap();
        db.insert_or_update_media(&item("/a.jpg", "image", "2024-01-01 10:00:00"))
            .unwrap();

        // Recién indexada, sin firma: la fila está y el mtime es None.
        let (fila, mtime) = db.entry_with_mtime("/a.jpg").unwrap().unwrap();
        assert_eq!(fila.original_path, "/a.jpg");
        assert_eq!(mtime, None);

        // Tras guardar la firma, el mismo método devuelve el mtime.
        db.set_signature("/a.jpg", 1_700_000_000_123_456_789, 4096)
            .unwrap();
        let (fila, mtime) = db.entry_with_mtime("/a.jpg").unwrap().unwrap();
        assert_eq!(mtime, Some(1_700_000_000_123_456_789));
        assert_eq!(fila.file_size, 4096);
    }

    #[test]
    fn set_signature_guarda_el_mtime_y_el_tamano() {
        let db = Database::in_memory().unwrap();
        db.insert_or_update_media(&item("/a.jpg", "image", "2024-01-01 10:00:00"))
            .unwrap();

        db.set_signature("/a.jpg", 42, 999).unwrap();

        let (fila, mtime) = db.entry_with_mtime("/a.jpg").unwrap().unwrap();
        assert_eq!(mtime, Some(42));
        assert_eq!(fila.file_size, 999);
    }

    #[test]
    fn set_signature_en_una_ruta_desconocida_no_hace_nada() {
        let db = Database::in_memory().unwrap();
        db.insert_or_update_media(&item("/a.jpg", "image", "2024-01-01 10:00:00"))
            .unwrap();

        db.set_signature("/otra.jpg", 42, 999).unwrap();

        assert_eq!(db.count().unwrap(), 1);
        assert!(db.entry_with_mtime("/otra.jpg").unwrap().is_none());
        assert_eq!(db.entry_with_mtime("/a.jpg").unwrap().unwrap().1, None);
    }

    #[test]
    fn una_base_vieja_sin_la_columna_mtime_se_migra_y_conserva_sus_filas() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE media_items (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                original_path TEXT NOT NULL UNIQUE,
                thumbnail_path TEXT NOT NULL,
                media_type TEXT NOT NULL,
                created_at TEXT NOT NULL,
                file_size INTEGER NOT NULL,
                indexed_at DATETIME DEFAULT CURRENT_TIMESTAMP
            );
            INSERT INTO media_items (original_path, thumbnail_path, media_type, created_at, file_size)
            VALUES ('/vieja.jpg', '/vieja.thumb', 'image', '2023-01-01 00:00:00', 7);",
        )
        .unwrap();

        let db = Database::from_connection(conn).unwrap();

        // La fila vieja sigue y no tiene firma todavía.
        assert_eq!(db.count().unwrap(), 1);
        let (fila, mtime) = db.entry_with_mtime("/vieja.jpg").unwrap().unwrap();
        assert_eq!(fila.file_size, 7);
        assert_eq!(mtime, None);

        // Y la columna nueva ya se puede usar.
        db.set_signature("/vieja.jpg", 5, 8).unwrap();
        assert_eq!(
            db.entry_with_mtime("/vieja.jpg").unwrap().unwrap().1,
            Some(5)
        );
    }

    #[test]
    fn migrar_dos_veces_la_columna_mtime_no_rompe_ni_borra_la_firma() {
        let db = Database::in_memory().unwrap();
        db.insert_or_update_media(&item("/a.jpg", "image", "2024-01-01 10:00:00"))
            .unwrap();
        db.set_signature("/a.jpg", 77, 3).unwrap();

        db.init_tables().unwrap();
        db.init_tables().unwrap();

        assert_eq!(db.entry_with_mtime("/a.jpg").unwrap().unwrap().1, Some(77));
    }

    #[test]
    fn clear_phash_saca_a_la_imagen_del_grupo_de_duplicados_y_la_vuelve_a_listar() {
        let db = Database::in_memory().unwrap();
        con_hash(&db, "/a.jpg", "2024-01-01 10:00:00", 9);
        con_hash(&db, "/b.jpg", "2024-01-02 10:00:00", 9);
        assert_eq!(db.duplicate_groups(0).unwrap().len(), 1);
        assert!(db.images_missing_phash().unwrap().is_empty());

        db.clear_phash("/a.jpg").unwrap();

        assert!(db.duplicate_groups(0).unwrap().is_empty());
        assert_eq!(
            db.images_missing_phash().unwrap(),
            vec!["/a.jpg".to_string()]
        );
    }

    #[test]
    fn clear_phash_en_una_ruta_desconocida_no_hace_nada() {
        let db = Database::in_memory().unwrap();
        con_hash(&db, "/a.jpg", "2024-01-01 10:00:00", 9);

        db.clear_phash("/no-esta.jpg").unwrap();

        assert_eq!(db.count().unwrap(), 1);
        assert!(db.images_missing_phash().unwrap().is_empty());
    }

    // --- Alta transaccional (#77) -------------------------------------------

    const RELIABLE_PHASH: u64 = 0x0F0F_F0F0_1234_5678;

    /// Una entrada completa de imagen con los derivados dados.
    fn entry_for<'a>(
        item: &'a MediaItem,
        apply_metadata: bool,
        phash: u64,
        signature: (i64, i64),
    ) -> IndexEntry<'a> {
        IndexEntry {
            item,
            apply_metadata,
            coords: Some(punto(10.0, 20.0)),
            phash: Some(phash),
            signature,
        }
    }

    fn item_with(path: &str, rating: Option<u8>, tags: &[&str]) -> MediaItem {
        let mut it = item(path, "image", "2024-01-01 10:00:00");
        it.rating = rating;
        it.tags = tags.iter().map(|t| t.to_string()).collect();
        it
    }

    #[test]
    fn index_entry_atomic_da_de_alta_la_fila_con_todos_sus_derivados() {
        let db = Database::in_memory().unwrap();
        let it = item_with("/a.jpg", Some(4), &["viaje", "playa"]);

        db.index_entry_atomic(&entry_for(&it, true, RELIABLE_PHASH, (1_700, 4096)))
            .unwrap();

        let (row, mtime) = db.entry_with_mtime("/a.jpg").unwrap().unwrap();
        assert_eq!(row.rating, Some(4));
        assert_eq!(row.tags, vec!["viaje", "playa"]);
        assert_eq!(row.file_size, 4096);
        assert_eq!(mtime, Some(1_700));
        // Ubicación comprobada y guardada.
        let geo = db.geolocated().unwrap();
        assert_eq!(geo.len(), 1);
        assert_eq!((geo[0].lat, geo[0].lon), (10.0, 20.0));
        assert!(db.images_missing_gps().unwrap().is_empty());
        // Hash guardado: ya no falta.
        assert!(db.images_missing_phash().unwrap().is_empty());
    }

    #[test]
    fn index_entry_atomic_con_un_hash_no_fiable_no_lo_guarda() {
        let db = Database::in_memory().unwrap();
        let it = item_with("/plana.jpg", None, &[]);

        db.index_entry_atomic(&entry_for(&it, false, 0, (1, 1)))
            .unwrap();

        assert_eq!(db.images_missing_phash().unwrap(), vec!["/plana.jpg"]);
        assert_eq!(
            db.entry_with_mtime("/plana.jpg").unwrap().unwrap().1,
            Some(1)
        );
    }

    #[test]
    fn index_entry_atomic_de_un_video_no_toca_ubicacion_ni_hash() {
        let db = Database::in_memory().unwrap();
        let it = item("/v.mp4", "video", "2024-01-01 10:00:00");
        let entry = IndexEntry {
            item: &it,
            apply_metadata: false,
            coords: None,
            phash: None,
            signature: (9, 99),
        };

        db.index_entry_atomic(&entry).unwrap();

        let (_, mtime) = db.entry_with_mtime("/v.mp4").unwrap().unwrap();
        assert_eq!(mtime, Some(9));
        assert!(db.geolocated().unwrap().is_empty());
    }

    #[test]
    fn si_falla_un_derivado_el_alta_nueva_no_deja_ni_la_fila() {
        let db = Database::in_memory().unwrap();
        db.exec_for_test(
            "CREATE TEMP TRIGGER falla_phash BEFORE UPDATE OF phash ON media_items \
             BEGIN SELECT RAISE(ABORT, 'boom'); END;",
        )
        .unwrap();
        let it = item_with("/a.jpg", Some(3), &["x"]);

        let r = db.index_entry_atomic(&entry_for(&it, true, RELIABLE_PHASH, (1, 1)));

        assert!(r.is_err());
        assert!(db.get_by_path("/a.jpg").unwrap().is_none());
        assert_eq!(db.count().unwrap(), 0);
    }

    #[test]
    fn si_falla_la_firma_el_alta_nueva_no_deja_ni_la_fila() {
        let db = Database::in_memory().unwrap();
        db.exec_for_test(
            "CREATE TEMP TRIGGER falla_firma BEFORE UPDATE OF mtime ON media_items \
             BEGIN SELECT RAISE(ABORT, 'boom'); END;",
        )
        .unwrap();
        let it = item_with("/a.jpg", None, &[]);

        let r = db.index_entry_atomic(&entry_for(&it, false, RELIABLE_PHASH, (1, 1)));

        assert!(r.is_err());
        assert!(db.get_by_path("/a.jpg").unwrap().is_none());
    }

    #[test]
    fn si_falla_un_derivado_al_reindexar_la_fila_conserva_su_estado_anterior() {
        let db = Database::in_memory().unwrap();
        let old = item_with("/a.jpg", Some(2), &["vieja"]);
        db.index_entry_atomic(&entry_for(&old, true, RELIABLE_PHASH, (100, 10)))
            .unwrap();
        db.exec_for_test(
            "CREATE TEMP TRIGGER falla_phash BEFORE UPDATE OF phash ON media_items \
             BEGIN SELECT RAISE(ABORT, 'boom'); END;",
        )
        .unwrap();
        let mut new_row = item_with("/a.jpg", Some(5), &["nueva"]);
        new_row.thumbnail_path = "/otra.thumb".to_string();
        new_row.created_at = "2025-02-02 12:00:00".to_string();
        let entry = IndexEntry {
            coords: Some(punto(1.0, 2.0)),
            ..entry_for(&new_row, true, 0x00FF_00FF_00FF_00FF, (200, 20))
        };

        assert!(db.index_entry_atomic(&entry).is_err());

        // Nada de lo nuevo se aplicó: ni la fila, ni los derivados, ni la firma.
        let (row, mtime) = db.entry_with_mtime("/a.jpg").unwrap().unwrap();
        assert_eq!(row.rating, Some(2));
        assert_eq!(row.tags, vec!["vieja"]);
        assert_eq!(row.thumbnail_path, "/a.jpg.thumb");
        assert_eq!(row.created_at, "2024-01-01 10:00:00");
        assert_eq!(row.file_size, 10);
        assert_eq!(mtime, Some(100));
        let geo = db.geolocated().unwrap();
        assert_eq!((geo[0].lat, geo[0].lon), (10.0, 20.0));
    }

    #[test]
    fn sin_metadata_autoritativa_se_conservan_el_puntaje_y_los_tags_viejos() {
        let db = Database::in_memory().unwrap();
        let old = item_with("/a.jpg", Some(5), &["uno"]);
        db.index_entry_atomic(&entry_for(&old, true, RELIABLE_PHASH, (1, 1)))
            .unwrap();
        // Sin sidecar legible: el item viene vacío pero no debe pisar lo guardado.
        let empty = item_with("/a.jpg", None, &[]);

        db.index_entry_atomic(&entry_for(&empty, false, RELIABLE_PHASH, (2, 1)))
            .unwrap();

        let row = db.get_by_path("/a.jpg").unwrap().unwrap();
        assert_eq!(row.rating, Some(5));
        assert_eq!(row.tags, vec!["uno"]);
    }

    #[test]
    fn con_metadata_autoritativa_vacia_se_limpian_el_puntaje_y_los_tags() {
        let db = Database::in_memory().unwrap();
        let old = item_with("/a.jpg", Some(5), &["uno"]);
        db.index_entry_atomic(&entry_for(&old, true, RELIABLE_PHASH, (1, 1)))
            .unwrap();
        let empty = item_with("/a.jpg", None, &[]);

        db.index_entry_atomic(&entry_for(&empty, true, RELIABLE_PHASH, (2, 1)))
            .unwrap();

        let row = db.get_by_path("/a.jpg").unwrap().unwrap();
        assert_eq!(row.rating, None);
        assert!(row.tags.is_empty());
    }

    // ---- Fecha de captura corregida (#91) ----

    const FOTO: &str = "/fotos/a.jpg";

    fn created_at_de(db: &Database, path: &str) -> String {
        db.get_by_path(path).unwrap().unwrap().created_at
    }

    fn precision_de(db: &Database, path: &str) -> Option<String> {
        db.get_by_path(path).unwrap().unwrap().date_precision
    }

    #[test]
    fn fijar_la_fecha_guarda_created_at_y_la_precision() {
        let db = Database::in_memory().unwrap();
        db.insert_or_update_media(&item(FOTO, "image", "2024-03-15 10:00:00"))
            .unwrap();
        assert_eq!(precision_de(&db, FOTO), None);

        db.set_capture_date(FOTO, "1987-06-01 00:00:00", "month")
            .unwrap();

        assert_eq!(created_at_de(&db, FOTO), "1987-06-01 00:00:00");
        assert_eq!(precision_de(&db, FOTO).as_deref(), Some("month"));
    }

    #[test]
    fn fijar_la_fecha_de_una_ruta_no_indexada_no_hace_nada() {
        let db = Database::in_memory().unwrap();
        db.set_capture_date("/no/existe.jpg", "1987-01-01 00:00:00", "year")
            .unwrap();
        assert!(db.get_by_path("/no/existe.jpg").unwrap().is_none());
    }

    #[test]
    fn reindexar_no_pisa_una_fecha_corregida() {
        let db = Database::in_memory().unwrap();
        db.insert_or_update_media(&item(FOTO, "image", "2024-03-15 10:00:00"))
            .unwrap();
        db.set_capture_date(FOTO, "1987-01-01 00:00:00", "year")
            .unwrap();

        // El escaneo vuelve a derivar la fecha del archivo y no la debe imponer.
        db.insert_or_update_media(&item(FOTO, "image", "2025-12-25 08:00:00"))
            .unwrap();

        assert_eq!(created_at_de(&db, FOTO), "1987-01-01 00:00:00");
        assert_eq!(precision_de(&db, FOTO).as_deref(), Some("year"));
    }

    #[test]
    fn reindexar_una_fila_sin_fijar_actualiza_la_fecha() {
        let db = Database::in_memory().unwrap();
        db.insert_or_update_media(&item(FOTO, "image", "2024-03-15 10:00:00"))
            .unwrap();

        db.insert_or_update_media(&item(FOTO, "image", "2025-12-25 08:00:00"))
            .unwrap();

        assert_eq!(created_at_de(&db, FOTO), "2025-12-25 08:00:00");
        assert_eq!(precision_de(&db, FOTO), None);
    }

    #[test]
    fn desplazar_una_fecha_sin_fijar_la_deja_fijada_como_completa() {
        let db = Database::in_memory().unwrap();
        db.insert_or_update_media(&item(FOTO, "image", "2024-03-15 10:00:00"))
            .unwrap();

        let r = db
            .shift_capture_dates(&[FOTO.to_string()], 3 * 3_600)
            .unwrap();

        assert_eq!(
            r,
            vec![(
                FOTO.to_string(),
                "2024-03-15 13:00:00".to_string(),
                "full".to_string()
            )]
        );
        assert_eq!(created_at_de(&db, FOTO), "2024-03-15 13:00:00");
        assert_eq!(precision_de(&db, FOTO).as_deref(), Some("full"));
        // Y un reindex posterior ya no la pisa.
        db.insert_or_update_media(&item(FOTO, "image", "2000-01-01 00:00:00"))
            .unwrap();
        assert_eq!(created_at_de(&db, FOTO), "2024-03-15 13:00:00");
    }

    #[test]
    fn desplazar_cruza_el_mes_y_el_anio_y_cambia_el_grupo_mensual() {
        let db = Database::in_memory().unwrap();
        db.insert_or_update_media(&item("/a.jpg", "image", "2023-12-31 23:00:00"))
            .unwrap();
        db.insert_or_update_media(&item("/b.jpg", "image", "2024-03-01 00:30:00"))
            .unwrap();

        db.shift_capture_dates(&["/a.jpg".to_string(), "/b.jpg".to_string()], 2 * 3_600)
            .unwrap();
        assert_eq!(created_at_de(&db, "/a.jpg"), "2024-01-01 01:00:00");
        assert_eq!(created_at_de(&db, "/b.jpg"), "2024-03-01 02:30:00");

        db.shift_capture_dates(&["/b.jpg".to_string()], -3 * 3_600)
            .unwrap();
        assert_eq!(created_at_de(&db, "/b.jpg"), "2024-02-29 23:30:00");
    }

    #[test]
    fn desplazar_conserva_la_precision_parcial() {
        let db = Database::in_memory().unwrap();
        db.insert_or_update_media(&item(FOTO, "image", "2024-03-15 10:00:00"))
            .unwrap();
        db.set_capture_date(FOTO, "1987-06-01 00:00:00", "month")
            .unwrap();

        let r = db.shift_capture_dates(&[FOTO.to_string()], 86_400).unwrap();

        assert_eq!(r[0].1, "1987-06-02 00:00:00");
        assert_eq!(r[0].2, "month");
        assert_eq!(precision_de(&db, FOTO).as_deref(), Some("month"));
    }

    #[test]
    fn desplazar_saltea_rutas_no_indexadas_y_fechas_ilegibles() {
        let db = Database::in_memory().unwrap();
        db.insert_or_update_media(&item("/ok.jpg", "image", "2024-03-15 10:00:00"))
            .unwrap();
        db.insert_or_update_media(&item("/rota.jpg", "image", "fecha rota"))
            .unwrap();

        let r = db
            .shift_capture_dates(
                &[
                    "/no-esta.jpg".to_string(),
                    "/rota.jpg".to_string(),
                    "/ok.jpg".to_string(),
                ],
                60,
            )
            .unwrap();

        assert_eq!(r.len(), 1);
        assert_eq!(r[0].0, "/ok.jpg");
        assert_eq!(created_at_de(&db, "/rota.jpg"), "fecha rota");
        assert_eq!(precision_de(&db, "/rota.jpg"), None);
    }

    #[test]
    fn desplazar_una_lista_vacia_no_devuelve_nada() {
        let db = Database::in_memory().unwrap();
        assert!(db.shift_capture_dates(&[], 60).unwrap().is_empty());
    }

    #[test]
    fn fijar_la_fecha_informa_cuantas_filas_toco() {
        let db = Database::in_memory().unwrap();
        db.insert_or_update_media(&item(FOTO, "image", "2024-03-15 10:00:00"))
            .unwrap();

        assert_eq!(
            db.set_capture_date(FOTO, "1987-01-01 00:00:00", "year")
                .unwrap(),
            1
        );
        assert_eq!(
            db.set_capture_date("/no/esta.jpg", "1987-01-01 00:00:00", "year")
                .unwrap(),
            0
        );
    }

    #[test]
    fn la_fecha_vigente_de_una_ruta_indexada_incluye_la_precision() {
        let db = Database::in_memory().unwrap();
        db.insert_or_update_media(&item(FOTO, "image", "2024-03-15 10:00:00"))
            .unwrap();
        assert_eq!(
            db.capture_date_of(FOTO).unwrap(),
            Some(("2024-03-15 10:00:00".to_string(), None))
        );

        db.set_capture_date(FOTO, "1987-06-01 00:00:00", "month")
            .unwrap();
        assert_eq!(
            db.capture_date_of(FOTO).unwrap(),
            Some(("1987-06-01 00:00:00".to_string(), Some("month".to_string())))
        );
    }

    #[test]
    fn la_fecha_vigente_de_una_ruta_no_indexada_es_none() {
        let db = Database::in_memory().unwrap();
        assert_eq!(db.capture_date_of("/no/esta.jpg").unwrap(), None);
    }

    #[test]
    fn limpiar_la_cache_conserva_la_fecha_corregida_y_el_reescaneo_no_la_pisa() {
        let db = Database::in_memory().unwrap();
        db.insert_or_update_media(&item("/a.jpg", "image", "2024-03-15 10:00:00"))
            .unwrap();
        db.insert_or_update_media(&item("/b.jpg", "image", "2024-03-16 11:00:00"))
            .unwrap();
        db.set_capture_date("/a.jpg", "1987-06-01 00:00:00", "month")
            .unwrap();

        let conservadas = db.clear_unpinned().unwrap();

        assert_eq!(conservadas, vec!["/a.jpg".to_string()]);
        assert!(db.get_by_path("/b.jpg").unwrap().is_none());
        let a = db.get_by_path("/a.jpg").unwrap().unwrap();
        assert_eq!(a.created_at, "1987-06-01 00:00:00");
        assert_eq!(a.date_precision.as_deref(), Some("month"));

        // El reescaneo vuelve a derivar las fechas del archivo.
        db.insert_or_update_media(&item("/a.jpg", "image", "2025-01-01 08:00:00"))
            .unwrap();
        db.insert_or_update_media(&item("/b.jpg", "image", "2025-02-02 09:00:00"))
            .unwrap();

        let a = db.get_by_path("/a.jpg").unwrap().unwrap();
        assert_eq!(a.created_at, "1987-06-01 00:00:00");
        assert_eq!(a.date_precision.as_deref(), Some("month"));
        let b = db.get_by_path("/b.jpg").unwrap().unwrap();
        assert_eq!(b.created_at, "2025-02-02 09:00:00");
        assert_eq!(b.date_precision, None);
    }

    #[test]
    fn limpiar_la_cache_sin_filas_fijadas_las_borra_todas() {
        let db = Database::in_memory().unwrap();
        db.insert_or_update_media(&item("/a.jpg", "image", "2024-03-15 10:00:00"))
            .unwrap();

        assert!(db.clear_unpinned().unwrap().is_empty());
        assert!(db.get_by_path("/a.jpg").unwrap().is_none());
    }

    // ─── Etiquetas jerárquicas ────────────────────────────────────────────────

    /// Una base con tres imágenes etiquetadas a distinta profundidad.
    fn con_etiquetas() -> Database {
        let db = Database::in_memory().unwrap();
        for (ruta, etiquetas) in [
            ("/a.jpg", &["viaje|japón|tokio"][..]),
            ("/b.jpg", &["viaje", "playa"][..]),
            ("/c.jpg", &["viajes"][..]),
            ("/d.jpg", &[][..]),
        ] {
            db.insert_or_update_media(&item(ruta, "image", "2024-03-15 10:00:00"))
                .unwrap();
            db.set_tags(ruta, &tags(etiquetas)).unwrap();
        }
        db
    }

    fn por_etiqueta(db: &Database, etiqueta: &str) -> Vec<String> {
        let mut rutas: Vec<String> = db
            .search(&MediaFilter {
                tags: Some(etiqueta.to_string()),
                ..MediaFilter::default()
            })
            .unwrap()
            .into_iter()
            .map(|i| i.original_path)
            .collect();
        rutas.sort();
        rutas
    }

    #[test]
    fn el_conteo_de_etiquetas_suma_sobre_todas_las_imagenes() {
        let db = con_etiquetas();
        db.set_tags("/d.jpg", &tags(&["playa"])).unwrap();

        let mut conteo = db.tag_counts().unwrap();
        conteo.sort();

        assert_eq!(
            conteo,
            vec![
                ("playa".to_string(), 2),
                ("viaje".to_string(), 1),
                ("viajes".to_string(), 1),
                ("viaje|japón|tokio".to_string(), 1),
            ]
        );
    }

    #[test]
    fn el_conteo_de_etiquetas_sin_imagenes_etiquetadas_es_vacio() {
        assert!(una_imagen().tag_counts().unwrap().is_empty());
    }

    #[test]
    fn un_json_de_etiquetas_corrupto_cuenta_como_sin_etiquetas() {
        let db = con_etiquetas();
        {
            let conn = db.conn.lock().unwrap();
            conn.execute(
                "UPDATE media_items SET tags = 'esto no es json' WHERE original_path = '/c.jpg'",
                [],
            )
            .unwrap();
        }

        let mut conteo = db.tag_counts().unwrap();
        conteo.sort();

        assert_eq!(
            conteo,
            vec![
                ("playa".to_string(), 1),
                ("viaje".to_string(), 1),
                ("viaje|japón|tokio".to_string(), 1),
            ]
        );
    }

    #[test]
    fn filtrar_por_etiqueta_trae_tambien_a_los_descendientes() {
        let db = con_etiquetas();
        assert_eq!(por_etiqueta(&db, "viaje"), vec!["/a.jpg", "/b.jpg"]);
        assert_eq!(por_etiqueta(&db, "viaje|japón"), vec!["/a.jpg"]);
    }

    #[test]
    fn filtrar_por_etiqueta_no_confunde_un_prefijo_de_texto() {
        let db = con_etiquetas();
        assert_eq!(por_etiqueta(&db, "viajes"), vec!["/c.jpg"]);
        assert!(!por_etiqueta(&db, "viaje").contains(&"/c.jpg".to_string()));
    }

    #[test]
    fn la_etiqueta_del_filtro_se_normaliza() {
        let db = con_etiquetas();
        assert_eq!(por_etiqueta(&db, " viaje "), vec!["/a.jpg", "/b.jpg"]);
        assert_eq!(por_etiqueta(&db, " viaje | japón "), vec!["/a.jpg"]);
    }

    #[test]
    fn una_etiqueta_vacia_no_filtra() {
        let db = con_etiquetas();
        assert_eq!(por_etiqueta(&db, "").len(), 4);
        assert_eq!(por_etiqueta(&db, " | ").len(), 4);
    }

    #[test]
    fn la_etiqueta_se_combina_con_los_otros_filtros() {
        let db = con_etiquetas();
        let r = db
            .search(&MediaFilter {
                tags: Some("viaje".to_string()),
                query: Some("a.jpg".to_string()),
                ..MediaFilter::default()
            })
            .unwrap();
        assert_eq!(r.len(), 1);
        assert_eq!(r[0].original_path, "/a.jpg");
    }

    /// Inserta una imagen con el JSON de etiquetas tal cual, sin pasar por
    /// `set_tags`: así entra una grafía vieja, como la que importa el escaneo.
    fn con_json_de_etiquetas(db: &Database, ruta: &str, json: &str) {
        db.insert_or_update_media(&item(ruta, "image", "2024-03-15 10:00:00"))
            .unwrap();
        let conn = db.conn.lock().unwrap();
        conn.execute(
            "UPDATE media_items SET tags = ?1 WHERE original_path = ?2",
            params![json, ruta],
        )
        .unwrap();
    }

    #[test]
    fn una_imagen_con_dos_grafias_de_la_misma_ruta_cuenta_una_vez() {
        let db = Database::in_memory().unwrap();
        con_json_de_etiquetas(&db, "/a.jpg", r#"["a| b","a|b"]"#);

        assert_eq!(db.tag_counts().unwrap(), vec![("a|b".to_string(), 1)]);
    }

    #[test]
    fn la_misma_etiqueta_en_dos_imagenes_cuenta_dos() {
        let db = Database::in_memory().unwrap();
        con_json_de_etiquetas(&db, "/a.jpg", r#"["a|b"]"#);
        con_json_de_etiquetas(&db, "/b.jpg", r#"["a | b"]"#);

        assert_eq!(db.tag_counts().unwrap(), vec![("a|b".to_string(), 2)]);
    }

    #[test]
    fn el_filtro_trae_una_etiqueta_guardada_con_grafia_vieja() {
        let db = Database::in_memory().unwrap();
        con_json_de_etiquetas(&db, "/vieja.jpg", r#"["viaje | japón"]"#);
        con_json_de_etiquetas(&db, "/otra.jpg", r#"["viajes | japón"]"#);

        assert_eq!(por_etiqueta(&db, "viaje"), vec!["/vieja.jpg"]);
    }

    // ─── Álbumes ─────────────────────────────────────────────────────────────

    /// Indexa una foto y devuelve su id.
    fn indexar(db: &Database, path: &str) -> i64 {
        db.insert_or_update_media(&item(path, "image", "2024-01-01 10:00:00"))
            .unwrap();
        db.get_by_path(path).unwrap().unwrap().id
    }

    fn rutas_del_album(db: &Database, album: i64) -> Vec<String> {
        db.album_items(album)
            .unwrap()
            .into_iter()
            .map(|i| i.original_path)
            .collect()
    }

    #[test]
    fn un_album_nuevo_aparece_vacio_en_la_lista() {
        let db = Database::in_memory().unwrap();
        let id = db.create_album("Viaje").unwrap();

        let albums = db.list_albums().unwrap();

        assert_eq!(albums.len(), 1);
        assert_eq!(albums[0].id, id);
        assert_eq!(albums[0].name, "Viaje");
        assert_eq!(albums[0].item_count, 0);
        assert!(db.album_items(id).unwrap().is_empty());
    }

    #[test]
    fn los_items_de_un_album_salen_en_el_orden_en_que_se_agregaron() {
        let db = Database::in_memory().unwrap();
        let a = indexar(&db, "/z.jpg");
        let b = indexar(&db, "/a.jpg");
        let c = indexar(&db, "/m.jpg");
        let album = db.create_album("Orden").unwrap();

        // Se agregan en un orden que no es el del id ni el alfabético.
        assert_eq!(db.add_items_to_album(album, &[c, a]).unwrap(), 2);
        assert_eq!(db.add_items_to_album(album, &[b]).unwrap(), 1);

        assert_eq!(
            rutas_del_album(&db, album),
            vec!["/m.jpg", "/z.jpg", "/a.jpg"]
        );
    }

    #[test]
    fn reagregar_los_mismos_items_no_duplica_ni_cuenta_nuevos() {
        let db = Database::in_memory().unwrap();
        let a = indexar(&db, "/a.jpg");
        let b = indexar(&db, "/b.jpg");
        let album = db.create_album("Repetidas").unwrap();
        db.add_items_to_album(album, &[a, b]).unwrap();

        let nuevos = db.add_items_to_album(album, &[a, b]).unwrap();

        assert_eq!(nuevos, 0);
        assert_eq!(db.album_items(album).unwrap().len(), 2);
        assert_eq!(db.list_albums().unwrap()[0].item_count, 2);
    }

    #[test]
    fn al_reagregar_una_mezcla_solo_cuentan_los_nuevos() {
        let db = Database::in_memory().unwrap();
        let a = indexar(&db, "/a.jpg");
        let b = indexar(&db, "/b.jpg");
        let album = db.create_album("Mezcla").unwrap();
        db.add_items_to_album(album, &[a]).unwrap();

        assert_eq!(db.add_items_to_album(album, &[a, b]).unwrap(), 1);
        assert_eq!(rutas_del_album(&db, album), vec!["/a.jpg", "/b.jpg"]);
    }

    #[test]
    fn una_foto_puede_estar_en_varios_albumes() {
        let db = Database::in_memory().unwrap();
        let foto = indexar(&db, "/compartida.jpg");
        let uno = db.create_album("Uno").unwrap();
        let dos = db.create_album("Dos").unwrap();

        db.add_items_to_album(uno, &[foto]).unwrap();
        db.add_items_to_album(dos, &[foto]).unwrap();

        assert_eq!(rutas_del_album(&db, uno), vec!["/compartida.jpg"]);
        assert_eq!(rutas_del_album(&db, dos), vec!["/compartida.jpg"]);
    }

    #[test]
    fn quitar_la_membresia_no_borra_la_foto_del_indice() {
        let db = Database::in_memory().unwrap();
        let a = indexar(&db, "/a.jpg");
        let b = indexar(&db, "/b.jpg");
        let album = db.create_album("Quitar").unwrap();
        db.add_items_to_album(album, &[a, b]).unwrap();

        let quitados = db.remove_items_from_album(album, &[a]).unwrap();

        assert_eq!(quitados, 1);
        assert_eq!(rutas_del_album(&db, album), vec!["/b.jpg"]);
        assert!(db.get_by_path("/a.jpg").unwrap().is_some());
        assert_eq!(db.list_albums().unwrap()[0].item_count, 1);
    }

    #[test]
    fn quitar_lo_que_no_estaba_no_suma() {
        let db = Database::in_memory().unwrap();
        let a = indexar(&db, "/a.jpg");
        let b = indexar(&db, "/b.jpg");
        let album = db.create_album("Nada").unwrap();
        db.add_items_to_album(album, &[a]).unwrap();

        assert_eq!(db.remove_items_from_album(album, &[b]).unwrap(), 0);
        assert_eq!(db.remove_items_from_album(album, &[]).unwrap(), 0);
        assert_eq!(rutas_del_album(&db, album), vec!["/a.jpg"]);
    }

    #[test]
    fn borrar_un_album_deja_las_fotos_y_no_toca_a_los_otros() {
        let db = Database::in_memory().unwrap();
        let compartida = indexar(&db, "/compartida.jpg");
        let propia = indexar(&db, "/propia.jpg");
        let borrado = db.create_album("Borrado").unwrap();
        let otro = db.create_album("Otro").unwrap();
        db.add_items_to_album(borrado, &[compartida, propia])
            .unwrap();
        db.add_items_to_album(otro, &[compartida]).unwrap();

        assert_eq!(db.delete_album(borrado).unwrap(), 1);

        let nombres: Vec<String> = db
            .list_albums()
            .unwrap()
            .into_iter()
            .map(|a| a.name)
            .collect();
        assert_eq!(nombres, vec!["Otro"]);
        assert!(db.get_by_path("/compartida.jpg").unwrap().is_some());
        assert!(db.get_by_path("/propia.jpg").unwrap().is_some());
        // Su membresía se fue; la del otro álbum sigue.
        assert!(db.album_items(borrado).unwrap().is_empty());
        assert_eq!(rutas_del_album(&db, otro), vec!["/compartida.jpg"]);
        assert_eq!(db.list_albums().unwrap()[0].item_count, 1);
    }

    #[test]
    fn borrar_un_album_que_no_existe_cambia_cero_filas() {
        let db = Database::in_memory().unwrap();
        assert_eq!(db.delete_album(999).unwrap(), 0);
    }

    #[test]
    fn borrar_la_foto_del_indice_la_saca_de_todos_los_albumes() {
        let db = Database::in_memory().unwrap();
        let se_va = indexar(&db, "/se-va.jpg");
        let queda = indexar(&db, "/queda.jpg");
        let uno = db.create_album("Uno").unwrap();
        let dos = db.create_album("Dos").unwrap();
        db.add_items_to_album(uno, &[se_va, queda]).unwrap();
        db.add_items_to_album(dos, &[se_va]).unwrap();

        db.remove_by_path("/se-va.jpg").unwrap();

        assert_eq!(rutas_del_album(&db, uno), vec!["/queda.jpg"]);
        assert!(db.album_items(dos).unwrap().is_empty());
        let conteos: Vec<(String, i64)> = db
            .list_albums()
            .unwrap()
            .into_iter()
            .map(|a| (a.name, a.item_count))
            .collect();
        assert_eq!(
            conteos,
            vec![("Dos".to_string(), 0), ("Uno".to_string(), 1)]
        );
    }

    #[test]
    fn la_lista_ordena_sin_mirar_mayusculas_y_cuenta_bien() {
        let db = Database::in_memory().unwrap();
        let a = indexar(&db, "/a.jpg");
        let b = indexar(&db, "/b.jpg");
        let c = indexar(&db, "/c.jpg");
        let zeta = db.create_album("zeta").unwrap();
        let alfa = db.create_album("Alfa").unwrap();
        let beta = db.create_album("beta").unwrap();
        let vacio = db.create_album("Cero").unwrap();
        db.add_items_to_album(alfa, &[a, b, c]).unwrap();
        db.add_items_to_album(beta, &[a]).unwrap();
        let _ = (zeta, vacio);

        let lista: Vec<(String, i64)> = db
            .list_albums()
            .unwrap()
            .into_iter()
            .map(|a| (a.name, a.item_count))
            .collect();

        assert_eq!(
            lista,
            vec![
                ("Alfa".to_string(), 3),
                ("beta".to_string(), 1),
                ("Cero".to_string(), 0),
                ("zeta".to_string(), 0),
            ]
        );
    }

    #[test]
    fn dos_albumes_con_el_mismo_nombre_se_ordenan_por_id() {
        let db = Database::in_memory().unwrap();
        let primero = db.create_album("Igual").unwrap();
        let segundo = db.create_album("igual").unwrap();

        let ids: Vec<i64> = db
            .list_albums()
            .unwrap()
            .into_iter()
            .map(|a| a.id)
            .collect();

        assert_eq!(ids, vec![primero, segundo]);
    }

    #[test]
    fn renombrar_cambia_el_nombre_y_avisa_si_no_existe() {
        let db = Database::in_memory().unwrap();
        let id = db.create_album("Viejo").unwrap();

        assert_eq!(db.rename_album(id, "Nuevo").unwrap(), 1);
        assert_eq!(db.list_albums().unwrap()[0].name, "Nuevo");
        assert_eq!(db.rename_album(999, "X").unwrap(), 0);
    }

    #[test]
    fn album_exists_distingue_el_que_hay_del_que_no() {
        let db = Database::in_memory().unwrap();
        let id = db.create_album("Hay").unwrap();

        assert!(db.album_exists(id).unwrap());
        assert!(!db.album_exists(id + 100).unwrap());
        db.delete_album(id).unwrap();
        assert!(!db.album_exists(id).unwrap());
    }

    #[test]
    fn crear_las_tablas_de_albumes_dos_veces_no_pierde_datos() {
        let db = Database::in_memory().unwrap();
        let foto = indexar(&db, "/a.jpg");
        let album = db.create_album("Persistente").unwrap();
        db.add_items_to_album(album, &[foto]).unwrap();

        {
            let conn = db.conn.lock().unwrap();
            Database::init_album_tables(&conn).unwrap();
        }

        assert_eq!(rutas_del_album(&db, album), vec!["/a.jpg"]);
    }

    #[test]
    fn limpiar_la_cache_conserva_la_foto_editada_in_situ_con_pertenencia_distinta_de_la_firma() {
        let db = Database::in_memory().unwrap();
        indexar(&db, "/insitu.jpg");
        indexar(&db, "/normal.jpg");
        // Editada in situ: la firma del archivo (B) ya no es la del sidecar propio (A).
        db.set_signature("/insitu.jpg", 200, 20).unwrap();
        db.set_owned_sidecar("/insitu.jpg", Some((100, 10)))
            .unwrap();
        // Normal: la pertenencia coincide con la firma, el reescaneo la reconstruye.
        db.set_signature("/normal.jpg", 300, 30).unwrap();
        db.set_owned_sidecar("/normal.jpg", Some((300, 30)))
            .unwrap();

        let conservadas = db.clear_unpinned().unwrap();

        assert_eq!(conservadas, vec!["/insitu.jpg".to_string()]);
        assert!(db.get_by_path("/insitu.jpg").unwrap().is_some());
        assert_eq!(db.owned_sidecar("/insitu.jpg").unwrap(), Some((100, 10)));
        assert!(db.get_by_path("/normal.jpg").unwrap().is_none());
    }

    #[test]
    fn limpiar_la_cache_conserva_las_fotos_que_estan_en_un_album() {
        let db = Database::in_memory().unwrap();
        let en_album = indexar(&db, "/en-album.jpg");
        indexar(&db, "/suelta.jpg");
        let album = db.create_album("Favoritas").unwrap();
        db.add_items_to_album(album, &[en_album]).unwrap();

        let conservadas = db.clear_unpinned().unwrap();

        assert_eq!(conservadas, vec!["/en-album.jpg".to_string()]);
        assert!(db.get_by_path("/en-album.jpg").unwrap().is_some());
        assert!(db.get_by_path("/suelta.jpg").unwrap().is_none());
        // La membresía sobrevive con el mismo id.
        assert_eq!(rutas_del_album(&db, album), vec!["/en-album.jpg"]);
        assert_eq!(db.list_albums().unwrap()[0].item_count, 1);
    }

    #[test]
    fn un_lote_con_un_id_inexistente_agrega_los_validos_y_no_falla() {
        let db = Database::in_memory().unwrap();
        let valido = indexar(&db, "/valida.jpg");
        let otro = indexar(&db, "/otra.jpg");
        let album = db.create_album("Mixto").unwrap();

        let nuevos = db
            .add_items_to_album(album, &[valido, 999_999, otro])
            .unwrap();

        assert_eq!(nuevos, 2);
        assert_eq!(
            rutas_del_album(&db, album),
            vec!["/valida.jpg", "/otra.jpg"]
        );
    }

    // --- Descripción o nota por elemento (#88) --------------------------------

    fn con_nota(path: &str, nota: Option<&str>) -> MediaItem {
        let mut it = item(path, "image", "2024-01-01 10:00:00");
        it.description = nota.map(str::to_string);
        it
    }

    fn nota_de(db: &Database, path: &str) -> Option<String> {
        db.get_by_path(path).unwrap().unwrap().description
    }

    fn buscar(db: &Database, texto: &str) -> Vec<String> {
        nombres(
            db,
            MediaFilter {
                query: s(texto),
                ..Default::default()
            },
        )
    }

    #[test]
    fn una_base_vieja_sin_la_columna_description_se_migra_y_conserva_sus_filas() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE media_items (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                original_path TEXT NOT NULL UNIQUE,
                thumbnail_path TEXT NOT NULL,
                media_type TEXT NOT NULL,
                created_at TEXT NOT NULL,
                file_size INTEGER NOT NULL,
                indexed_at DATETIME DEFAULT CURRENT_TIMESTAMP
            );
            INSERT INTO media_items (original_path, thumbnail_path, media_type, created_at, file_size)
            VALUES ('/vieja.jpg', '/vieja.thumb', 'image', '2023-01-01 00:00:00', 7);",
        )
        .unwrap();

        let db = Database::from_connection(conn).unwrap();

        let fila = db.get_by_path("/vieja.jpg").unwrap().unwrap();
        assert_eq!(fila.file_size, 7);
        assert_eq!(fila.description, None);
        db.set_description("/vieja.jpg", Some("nota")).unwrap();
        assert_eq!(nota_de(&db, "/vieja.jpg").as_deref(), Some("nota"));
    }

    #[test]
    fn migrar_dos_veces_la_columna_description_no_rompe_ni_borra_la_nota() {
        let db = Database::in_memory().unwrap();
        db.insert_or_update_media(&con_nota("/a.jpg", Some("conservada")))
            .unwrap();
        db.init_tables().unwrap();
        db.init_tables().unwrap();
        assert_eq!(nota_de(&db, "/a.jpg").as_deref(), Some("conservada"));
    }

    #[test]
    fn set_description_fija_la_nota_sin_tocar_los_otros_campos() {
        let db = Database::in_memory().unwrap();
        let mut it = item("/a.jpg", "image", "2024-01-01 10:00:00");
        it.rating = Some(4);
        it.tags = vec!["playa".into()];
        db.insert_or_update_media(&it).unwrap();

        db.set_description("/a.jpg", Some("Mi nota")).unwrap();

        let fila = db.get_by_path("/a.jpg").unwrap().unwrap();
        assert_eq!(fila.description.as_deref(), Some("Mi nota"));
        assert_eq!(fila.rating, Some(4));
        assert_eq!(fila.tags, vec!["playa"]);
    }

    #[test]
    fn set_description_con_none_o_en_blanco_limpia_la_nota() {
        let db = Database::in_memory().unwrap();
        db.insert_or_update_media(&con_nota("/a.jpg", Some("x")))
            .unwrap();

        db.set_description("/a.jpg", None).unwrap();
        assert_eq!(nota_de(&db, "/a.jpg"), None);

        db.set_description("/a.jpg", Some("otra")).unwrap();
        db.set_description("/a.jpg", Some("  \n ")).unwrap();
        assert_eq!(
            nota_de(&db, "/a.jpg"),
            None,
            "un blanco se guarda como NULL"
        );
    }

    #[test]
    fn set_description_en_una_ruta_desconocida_no_hace_nada() {
        let db = Database::in_memory().unwrap();
        db.insert_or_update_media(&con_nota("/a.jpg", Some("x")))
            .unwrap();

        db.set_description("/otra.jpg", Some("nota")).unwrap();

        assert_eq!(db.count().unwrap(), 1);
        assert!(db.get_by_path("/otra.jpg").unwrap().is_none());
        assert_eq!(nota_de(&db, "/a.jpg").as_deref(), Some("x"));
    }

    #[test]
    fn el_alta_guarda_la_descripcion_del_item() {
        let db = Database::in_memory().unwrap();
        db.insert_or_update_media(&con_nota("/a.jpg", Some("  con espacios  ")))
            .unwrap();
        assert_eq!(nota_de(&db, "/a.jpg").as_deref(), Some("con espacios"));
    }

    #[test]
    fn reindexar_sin_descripcion_conserva_la_vieja() {
        let db = Database::in_memory().unwrap();
        db.insert_or_update_media(&con_nota("/a.jpg", Some("vieja")))
            .unwrap();

        db.insert_or_update_media(&con_nota("/a.jpg", None))
            .unwrap();
        db.insert_or_update_media(&con_nota("/a.jpg", Some("   ")))
            .unwrap();

        assert_eq!(nota_de(&db, "/a.jpg").as_deref(), Some("vieja"));
    }

    #[test]
    fn reindexar_con_una_descripcion_nueva_la_reemplaza() {
        let db = Database::in_memory().unwrap();
        db.insert_or_update_media(&con_nota("/a.jpg", Some("vieja")))
            .unwrap();
        db.insert_or_update_media(&con_nota("/a.jpg", Some("nueva")))
            .unwrap();
        assert_eq!(nota_de(&db, "/a.jpg").as_deref(), Some("nueva"));
    }

    #[test]
    fn index_entry_atomic_con_sidecar_aplica_la_descripcion_incluso_para_limpiarla() {
        let db = Database::in_memory().unwrap();
        db.insert_or_update_media(&con_nota("/a.jpg", Some("vieja")))
            .unwrap();

        // Con sidecar legible y sin nota: es autoritativo y la limpia.
        let sin_nota = con_nota("/a.jpg", None);
        db.index_entry_atomic(&entry_for(&sin_nota, true, RELIABLE_PHASH, (1, 1)))
            .unwrap();
        assert_eq!(nota_de(&db, "/a.jpg"), None);

        // Con sidecar legible y con nota: la guarda.
        let con = con_nota("/a.jpg", Some("del sidecar"));
        db.index_entry_atomic(&entry_for(&con, true, RELIABLE_PHASH, (2, 2)))
            .unwrap();
        assert_eq!(nota_de(&db, "/a.jpg").as_deref(), Some("del sidecar"));
    }

    #[test]
    fn index_entry_atomic_sin_sidecar_conserva_la_descripcion_de_la_cache() {
        let db = Database::in_memory().unwrap();
        db.insert_or_update_media(&con_nota("/a.jpg", Some("en cache")))
            .unwrap();

        let sin_nota = con_nota("/a.jpg", None);
        db.index_entry_atomic(&entry_for(&sin_nota, false, RELIABLE_PHASH, (1, 1)))
            .unwrap();

        assert_eq!(nota_de(&db, "/a.jpg").as_deref(), Some("en cache"));
    }

    #[test]
    fn la_busqueda_encuentra_una_foto_por_su_descripcion() {
        let db = Database::in_memory().unwrap();
        db.insert_or_update_media(&con_nota("/f/uno.jpg", Some("Cumpleaños de la abuela")))
            .unwrap();
        db.insert_or_update_media(&con_nota("/f/dos.jpg", None))
            .unwrap();

        assert_eq!(buscar(&db, "abuela"), vec!["uno.jpg"]);
    }

    #[test]
    fn la_busqueda_sigue_encontrando_por_nombre_y_mezcla_nombre_y_descripcion() {
        let db = Database::in_memory().unwrap();
        db.insert_or_update_media(&con_nota("/f/torta.jpg", None))
            .unwrap();
        let mut otra = con_nota("/f/otra.jpg", Some("una torta enorme"));
        otra.created_at = "2024-02-02 10:00:00".into();
        db.insert_or_update_media(&otra).unwrap();
        db.insert_or_update_media(&con_nota("/f/nada.jpg", Some("sin relación")))
            .unwrap();

        // `otra.jpg` es más nueva, así que sale primero.
        assert_eq!(buscar(&db, "torta"), vec!["otra.jpg", "torta.jpg"]);
    }

    #[test]
    fn la_busqueda_en_la_descripcion_no_distingue_mayusculas_ni_acentos_de_unicode() {
        let db = Database::in_memory().unwrap();
        db.insert_or_update_media(&con_nota("/f/a.jpg", Some("ÁRBOL de Navidad")))
            .unwrap();
        assert_eq!(buscar(&db, "árbol"), vec!["a.jpg"]);
        assert_eq!(buscar(&db, "NAVIDAD"), vec!["a.jpg"]);
    }

    #[test]
    fn la_busqueda_por_descripcion_se_combina_con_los_otros_filtros() {
        let db = Database::in_memory().unwrap();
        db.insert_or_update_media(&con_nota("/f/foto.jpg", Some("mar azul")))
            .unwrap();
        let mut video = con_nota("/f/clip.mp4", Some("mar azul"));
        video.media_type = "video".into();
        db.insert_or_update_media(&video).unwrap();
        db.insert_or_update_media(&con_nota("/g/otra.jpg", Some("mar azul")))
            .unwrap();

        let r = nombres(
            &db,
            MediaFilter {
                query: s("azul"),
                media_type: s("image"),
                folder: s("/f"),
                ..Default::default()
            },
        );
        assert_eq!(r, vec!["foto.jpg"]);
    }

    #[test]
    fn los_comodines_like_en_la_busqueda_por_descripcion_se_toman_literales() {
        let db = Database::in_memory().unwrap();
        db.insert_or_update_media(&con_nota("/f/pct.jpg", Some("100% listo")))
            .unwrap();
        db.insert_or_update_media(&con_nota("/f/guion.jpg", Some("a_b")))
            .unwrap();
        db.insert_or_update_media(&con_nota("/f/otra.jpg", Some("axb listo")))
            .unwrap();

        assert_eq!(buscar(&db, "%"), vec!["pct.jpg"]);
        assert_eq!(buscar(&db, "a_b"), vec!["guion.jpg"]);
        assert_eq!(buscar(&db, "100%"), vec!["pct.jpg"]);
    }

    #[test]
    fn una_aguja_que_no_esta_ni_en_el_nombre_ni_en_la_nota_no_devuelve_nada() {
        let db = Database::in_memory().unwrap();
        db.insert_or_update_media(&con_nota("/f/a.jpg", Some("hola")))
            .unwrap();
        assert!(buscar(&db, "chau").is_empty());
    }

    // Con la columna nueva se corrieron los índices de las columnas que se leen
    // detrás de `row_to_item`: lat/lon, phash y mtime tienen que seguir bien.

    #[test]
    fn con_descripcion_el_mapa_sigue_leyendo_lat_y_lon_en_su_lugar() {
        let db = Database::in_memory().unwrap();
        db.insert_or_update_media(&con_nota("/a.jpg", Some("con nota")))
            .unwrap();
        db.set_coordinates("/a.jpg", punto(-34.5, -58.25)).unwrap();

        let mapa = db.geolocated().unwrap();

        assert_eq!(mapa.len(), 1);
        assert_eq!((mapa[0].lat, mapa[0].lon), (-34.5, -58.25));
        assert_eq!(mapa[0].item.description.as_deref(), Some("con nota"));
        assert_eq!(mapa[0].item.original_path, "/a.jpg");
    }

    #[test]
    fn con_descripcion_los_duplicados_siguen_leyendo_el_phash_en_su_lugar() {
        let db = Database::in_memory().unwrap();
        db.insert_or_update_media(&con_nota("/a.jpg", Some("nota a")))
            .unwrap();
        db.insert_or_update_media(&con_nota("/b.jpg", Some("nota b")))
            .unwrap();
        db.set_phash("/a.jpg", 0b1010).unwrap();
        db.set_phash("/b.jpg", 0b1010).unwrap();

        let grupos = db.duplicate_groups(0).unwrap();

        assert_eq!(grupos.len(), 1);
        let mut notas: Vec<_> = grupos[0]
            .iter()
            .map(|i| i.description.clone().unwrap())
            .collect();
        notas.sort();
        assert_eq!(notas, vec!["nota a", "nota b"]);
        assert!(db.images_missing_phash().unwrap().is_empty());
    }

    #[test]
    fn con_descripcion_entry_with_mtime_sigue_devolviendo_el_mtime() {
        let db = Database::in_memory().unwrap();
        db.insert_or_update_media(&con_nota("/a.jpg", Some("nota")))
            .unwrap();
        db.set_signature("/a.jpg", 123_456, 789).unwrap();

        let (fila, mtime) = db.entry_with_mtime("/a.jpg").unwrap().unwrap();

        assert_eq!(mtime, Some(123_456));
        assert_eq!(fila.file_size, 789);
        assert_eq!(fila.description.as_deref(), Some("nota"));
    }

    #[test]
    fn la_descripcion_viaja_en_los_ids_de_un_album() {
        let db = Database::in_memory().unwrap();
        db.insert_or_update_media(&con_nota("/a.jpg", Some("en álbum")))
            .unwrap();
        let id = db.get_by_path("/a.jpg").unwrap().unwrap().id;
        let album = db.create_album("A").unwrap();
        db.add_items_to_album(album, &[id]).unwrap();

        let items = db.album_items(album).unwrap();

        assert_eq!(items.len(), 1);
        assert_eq!(items[0].description.as_deref(), Some("en álbum"));
    }

    #[test]
    fn la_descripcion_se_serializa_en_el_json_del_item() {
        let db = Database::in_memory().unwrap();
        db.insert_or_update_media(&con_nota("/a.jpg", Some("json")))
            .unwrap();
        let json = serde_json::to_value(db.get_by_path("/a.jpg").unwrap().unwrap()).unwrap();
        assert_eq!(json["description"], "json");
    }

    // --- Búsqueda unificada con autocompletado (#85) --------------------------

    fn con_tags(path: &str, nota: Option<&str>, tags: &[&str]) -> MediaItem {
        let mut it = con_nota(path, nota);
        it.tags = tags.iter().map(|t| t.to_string()).collect();
        it
    }

    fn base_unificada() -> Database {
        let db = Database::in_memory().unwrap();
        for it in [
            con_tags("/f/IMG_001.jpg", None, &["viaje|japón|tokio"]),
            con_tags("/f/IMG_002.jpg", Some("atardecer en el mar"), &[]),
            con_tags("/f/IMG_003.jpg", None, &["familia"]),
            con_tags("/f/descuento_50%.jpg", None, &[]),
            con_tags("/f/oferta.jpg", None, &[]),
            con_tags("/f/foto_a.jpg", None, &[]),
            con_tags("/f/fotoXa.jpg", None, &[]),
        ] {
            db.insert_or_update_media(&it).unwrap();
        }
        db
    }

    fn buscar_orden(db: &Database, texto: &str) -> Vec<String> {
        let mut r = buscar(db, texto);
        r.sort();
        r
    }

    #[test]
    fn una_foto_entra_en_la_busqueda_solo_por_su_etiqueta() {
        let r = buscar(&base_unificada(), "tokio");
        assert_eq!(r, ["IMG_001.jpg"]);
    }

    #[test]
    fn la_busqueda_encuentra_un_tramo_intermedio_de_la_etiqueta_jerarquica() {
        let r = buscar(&base_unificada(), "japón");
        assert_eq!(r, ["IMG_001.jpg"]);
    }

    #[test]
    fn la_etiqueta_no_distingue_mayusculas() {
        let r = buscar(&base_unificada(), "FAMILIA");
        assert_eq!(r, ["IMG_003.jpg"]);
    }

    #[test]
    fn el_nombre_del_archivo_sigue_encontrando() {
        let r = buscar(&base_unificada(), "oferta");
        assert_eq!(r, ["oferta.jpg"]);
    }

    #[test]
    fn la_descripcion_sigue_encontrando() {
        let r = buscar(&base_unificada(), "atardecer");
        assert_eq!(r, ["IMG_002.jpg"]);
    }

    #[test]
    fn la_busqueda_une_nombre_descripcion_y_etiqueta_en_un_solo_texto() {
        // "img_00" está en tres nombres; "mar" sólo en una nota; "tokio" sólo en una etiqueta.
        let db = base_unificada();
        assert_eq!(
            buscar_orden(&db, "img_00"),
            ["IMG_001.jpg", "IMG_002.jpg", "IMG_003.jpg"]
        );
        assert_eq!(buscar(&db, "mar"), ["IMG_002.jpg"]);
        assert_eq!(buscar(&db, "tokio"), ["IMG_001.jpg"]);
    }

    #[test]
    fn el_porcentaje_se_busca_como_caracter_literal_y_no_como_comodin() {
        let r = buscar(&base_unificada(), "%");
        assert_eq!(r, ["descuento_50%.jpg"]);
    }

    #[test]
    fn el_guion_bajo_se_busca_como_caracter_literal_y_no_como_comodin() {
        // `_` como comodín de SQL traería también `fotoXa.jpg`.
        let r = buscar(&base_unificada(), "foto_a");
        assert_eq!(r, ["foto_a.jpg"]);
    }

    #[test]
    fn la_busqueda_no_mira_la_carpeta_aunque_la_etiqueta_si() {
        let db = Database::in_memory().unwrap();
        db.insert_or_update_media(&con_tags("/playa/a.jpg", None, &[]))
            .unwrap();
        db.insert_or_update_media(&con_tags("/otra/b.jpg", None, &["playa"]))
            .unwrap();
        assert_eq!(buscar(&db, "playa"), ["b.jpg"]);
    }

    #[test]
    fn el_texto_se_combina_con_los_filtros_estructurados() {
        let db = Database::in_memory().unwrap();
        let mut foto = con_tags("/f/a.jpg", None, &["mar"]);
        foto.media_type = "image".into();
        let mut video = con_tags("/f/b.mp4", None, &["mar"]);
        video.media_type = "video".into();
        db.insert_or_update_media(&foto).unwrap();
        db.insert_or_update_media(&video).unwrap();

        let r = nombres(
            &db,
            MediaFilter {
                query: s("mar"),
                media_type: s("video"),
                ..Default::default()
            },
        );
        assert_eq!(r, ["b.mp4"]);
    }

    #[test]
    fn el_texto_se_combina_con_el_filtro_jerarquico_de_etiqueta() {
        let db = base_unificada();
        let r = nombres(
            &db,
            MediaFilter {
                query: s("img"),
                tags: s("viaje"),
                ..Default::default()
            },
        );
        assert_eq!(r, ["IMG_001.jpg"]);
    }

    #[test]
    fn la_etiqueta_de_grafia_vieja_se_encuentra_con_la_grafia_canonica() {
        // El escaneo importa `"viaje | japón"` tal cual; el autocompletado ofrece
        // `"viaje|japón"`, y elegirla tiene que traer la foto.
        let db = Database::in_memory().unwrap();
        db.insert_or_update_media(&con_tags("/f/a.jpg", None, &["viaje | japón"]))
            .unwrap();
        assert_eq!(buscar(&db, "viaje|japón"), ["a.jpg"]);
    }

    #[test]
    fn la_etiqueta_de_grafia_vieja_sigue_encontrandose_con_texto_libre() {
        let db = Database::in_memory().unwrap();
        db.insert_or_update_media(&con_tags("/f/a.jpg", None, &["viaje | japón"]))
            .unwrap();
        assert_eq!(buscar(&db, "japón"), ["a.jpg"]);
        assert_eq!(buscar(&db, "viaje | japón"), ["a.jpg"]);
    }

    #[test]
    fn la_grafia_canonica_no_trae_fotos_de_otra_etiqueta() {
        let db = Database::in_memory().unwrap();
        db.insert_or_update_media(&con_tags("/f/a.jpg", None, &["viaje | japón"]))
            .unwrap();
        db.insert_or_update_media(&con_tags("/f/b.jpg", None, &["viaje|china"]))
            .unwrap();
        assert_eq!(buscar(&db, "viaje|japón"), ["a.jpg"]);
    }

    fn conteos(pares: &[(&str, usize)]) -> Vec<(String, usize)> {
        pares.iter().map(|(t, n)| (t.to_string(), *n)).collect()
    }

    #[test]
    fn las_sugerencias_ponen_la_hoja_antes_que_el_tramo_y_el_tramo_antes_que_el_resto() {
        // Prefijo "jap": hoja "japonesa" (0), tramo "japón" (1), sólo contenido "anajap" (2).
        // El conteo va al revés a propósito: el rango pesa más que el uso.
        let c = conteos(&[
            ("zz|anajap", 90),
            ("viaje|japón|tokio", 50),
            ("comida|japonesa", 1),
        ]);
        assert_eq!(
            rank_tag_suggestions(&c, "jap", 10),
            ["comida|japonesa", "viaje|japón|tokio", "zz|anajap"]
        );
    }

    #[test]
    fn las_sugerencias_del_mismo_rango_van_por_uso_y_luego_alfabeticas() {
        let c = conteos(&[("beta", 2), ("axiom", 2), ("alfa", 2), ("azul", 9)]);
        // "beta" sólo contiene la «a» (rango 2): va último pese a empatar en uso.
        assert_eq!(
            rank_tag_suggestions(&c, "a", 10),
            ["azul", "alfa", "axiom", "beta"]
        );
    }

    #[test]
    fn las_sugerencias_con_prefijo_en_blanco_son_las_mas_usadas() {
        let c = conteos(&[("rara", 1), ("comun", 30), ("media", 5)]);
        assert_eq!(
            rank_tag_suggestions(&c, "   ", 10),
            ["comun", "media", "rara"]
        );
    }

    #[test]
    fn las_sugerencias_respetan_el_limite() {
        let c = conteos(&[("a1", 4), ("a2", 3), ("a3", 2), ("a4", 1)]);
        assert_eq!(rank_tag_suggestions(&c, "a", 2), ["a1", "a2"]);
        assert!(rank_tag_suggestions(&c, "a", 0).is_empty());
    }

    #[test]
    fn las_sugerencias_no_distinguen_mayusculas_y_descartan_lo_que_no_coincide() {
        let c = conteos(&[("Familia", 3), ("viaje", 9)]);
        assert_eq!(rank_tag_suggestions(&c, "FAM", 10), ["Familia"]);
        assert!(rank_tag_suggestions(&c, "zzz", 10).is_empty());
    }

    #[test]
    fn las_sugerencias_de_la_base_pesan_por_cantidad_de_fotos() {
        let db = Database::in_memory().unwrap();
        for (path, tags) in [
            ("/a.jpg", &["tren"][..]),
            ("/b.jpg", &["trabajo"][..]),
            ("/c.jpg", &["trabajo"][..]),
        ] {
            db.insert_or_update_media(&con_tags(path, None, tags))
                .unwrap();
        }
        assert_eq!(db.tag_suggestions("tr", 10).unwrap(), ["trabajo", "tren"]);
        assert_eq!(db.tag_suggestions("", 1).unwrap(), ["trabajo"]);
    }

    fn item_con_tamano(path: &str, file_size: i64) -> MediaItem {
        MediaItem {
            file_size,
            ..item(path, "image", "2024-01-01 10:00:00")
        }
    }

    #[test]
    fn las_rutas_por_tamano_devuelven_solo_las_que_miden_lo_pedido() {
        let db = Database::in_memory().unwrap();
        for (ruta, tamano) in [
            ("/a.jpg", 10),
            ("/b.jpg", 20),
            ("/c.jpg", 10),
            ("/d.jpg", 30),
        ] {
            db.insert_or_update_media(&item_con_tamano(ruta, tamano))
                .unwrap();
        }

        let mut rutas = db.paths_with_file_sizes(&[10, 30]).unwrap();
        rutas.sort();

        assert_eq!(rutas, ["/a.jpg", "/c.jpg", "/d.jpg"]);
    }

    #[test]
    fn las_rutas_por_tamano_sin_coincidencia_o_sin_tamanos_dan_vacio() {
        let db = Database::in_memory().unwrap();
        db.insert_or_update_media(&item_con_tamano("/a.jpg", 10))
            .unwrap();

        assert!(db.paths_with_file_sizes(&[99]).unwrap().is_empty());
        assert!(db.paths_with_file_sizes(&[]).unwrap().is_empty());
    }

    #[test]
    fn la_pertenencia_del_sidecar_arranca_vacia_se_graba_y_se_limpia() {
        let db = Database::in_memory().unwrap();
        db.insert_or_update_media(&item("/a/foto.jpg", "image", "2024-01-01 10:00:00"))
            .unwrap();
        assert_eq!(db.owned_sidecar("/a/foto.jpg").unwrap(), None);

        db.set_owned_sidecar("/a/foto.jpg", Some((123, 456)))
            .unwrap();
        assert_eq!(db.owned_sidecar("/a/foto.jpg").unwrap(), Some((123, 456)));

        db.set_owned_sidecar("/a/foto.jpg", None).unwrap();
        assert_eq!(db.owned_sidecar("/a/foto.jpg").unwrap(), None);
    }

    #[test]
    fn la_pertenencia_de_una_ruta_no_indexada_es_ninguna_y_grabarla_no_falla() {
        let db = Database::in_memory().unwrap();
        assert_eq!(db.owned_sidecar("/no/esta.jpg").unwrap(), None);
        db.set_owned_sidecar("/no/esta.jpg", Some((1, 2))).unwrap();
        assert_eq!(db.owned_sidecar("/no/esta.jpg").unwrap(), None);
    }

    #[test]
    fn la_pertenencia_sobrevive_a_reindexar_la_fila() {
        let db = Database::in_memory().unwrap();
        let foto = item("/a/foto.jpg", "image", "2024-01-01 10:00:00");
        db.insert_or_update_media(&foto).unwrap();
        db.set_owned_sidecar("/a/foto.jpg", Some((7, 8))).unwrap();

        // El upsert del escaneo no nombra las columnas de pertenencia: no las pisa.
        db.insert_or_update_media(&foto).unwrap();

        assert_eq!(db.owned_sidecar("/a/foto.jpg").unwrap(), Some((7, 8)));
    }

    #[test]
    fn una_fila_borrada_y_vuelta_a_indexar_no_hereda_la_pertenencia() {
        let db = Database::in_memory().unwrap();
        let foto = item("/a/foto.jpg", "image", "2024-01-01 10:00:00");
        db.insert_or_update_media(&foto).unwrap();
        db.set_owned_sidecar("/a/foto.jpg", Some((7, 8))).unwrap();

        db.remove_by_path("/a/foto.jpg").unwrap();
        db.insert_or_update_media(&foto).unwrap();

        assert_eq!(db.owned_sidecar("/a/foto.jpg").unwrap(), None);
    }

    #[test]
    fn una_base_sin_las_columnas_de_pertenencia_las_agrega_al_migrar() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute(
            "CREATE TABLE media_items (id INTEGER PRIMARY KEY, original_path TEXT UNIQUE)",
            [],
        )
        .unwrap();
        Database::ensure_metadata_columns(&conn).unwrap();
        // Idempotente: una segunda pasada no falla.
        Database::ensure_metadata_columns(&conn).unwrap();
        conn.execute(
            "INSERT INTO media_items (original_path) VALUES ('/a.jpg')",
            [],
        )
        .unwrap();
        Database::set_owned_sidecar_conn(&conn, "/a.jpg", Some((3, 4))).unwrap();
        let fila: (Option<i64>, Option<i64>) = conn
            .query_row(
                "SELECT owned_sidecar_mtime, owned_sidecar_size FROM media_items",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert_eq!(fila, (Some(3), Some(4)));
    }
}
