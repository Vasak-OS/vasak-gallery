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
}

/// El nombre del archivo y la carpeta salen del `original_path` en SQL, sin
/// tocar el esquema. `rtrim(p, replace(p, '/', ''))` recorta del final todo lo
/// que no es una barra: lo que queda es el directorio con su barra final (la
/// carpeta), y lo que se sacó es el nombre del archivo.
const SQL_DIR: &str = "rtrim(original_path, replace(original_path, '/', ''))";
const SQL_BASENAME: &str =
    "replace(original_path, rtrim(original_path, replace(original_path, '/', '')), '')";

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

fn row_to_item(row: &Row) -> SqliteResult<MediaItem> {
    Ok(MediaItem {
        id: row.get(0)?,
        original_path: row.get(1)?,
        thumbnail_path: row.get(2)?,
        media_type: row.get(3)?,
        created_at: row.get(4)?,
        file_size: row.get(5)?,
    })
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PaginatedResult {
    pub items: Vec<MediaItem>,
    pub total: i64,
    pub page: i64,
    pub per_page: i64,
    pub total_pages: i64,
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

    fn from_connection(conn: Connection) -> SqliteResult<Self> {
        conn.execute_batch("PRAGMA journal_mode = WAL; PRAGMA synchronous = NORMAL;")?;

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
        self.conn.lock().unwrap().execute_batch(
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
        Ok(())
    }

    pub fn insert_or_update_media(&self, item: &MediaItem) -> SqliteResult<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "INSERT OR REPLACE INTO media_items (original_path, thumbnail_path, media_type, created_at, file_size)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![
                &item.original_path,
                &item.thumbnail_path,
                &item.media_type,
                &item.created_at,
                &item.file_size,
            ],
        )?;
        Ok(())
    }

    pub fn get_by_path(&self, path: &str) -> SqliteResult<Option<MediaItem>> {
        let conn = self.conn.lock().unwrap();
        conn.query_row(
            "SELECT id, original_path, thumbnail_path, media_type, created_at, file_size
             FROM media_items WHERE original_path = ?1",
            params![path],
            |row| {
                Ok(MediaItem {
                    id: row.get(0)?,
                    original_path: row.get(1)?,
                    thumbnail_path: row.get(2)?,
                    media_type: row.get(3)?,
                    created_at: row.get(4)?,
                    file_size: row.get(5)?,
                })
            },
        )
        .optional()
    }

    /// Busca sobre el índice con los filtros que traiga `filter`; sin ninguno,
    /// devuelve todo. Cada campo presente agrega una condición a una sola
    /// consulta, siempre ordenada por fecha de captura, lo más nuevo primero.
    pub fn search(&self, filter: &MediaFilter) -> SqliteResult<Vec<MediaItem>> {
        let conn = self.conn.lock().unwrap();

        let mut sql = String::from(
            "SELECT id, original_path, thumbnail_path, media_type, created_at, file_size \
             FROM media_items WHERE 1 = 1",
        );
        // Todos los parámetros son texto; se ligan en orden a los `?` anónimos.
        let mut args: Vec<String> = Vec::new();

        if let Some(name) = non_empty(&filter.query) {
            sql.push_str(&format!(
                " AND ulower({SQL_BASENAME}) LIKE '%' || ? || '%' ESCAPE '\\'"
            ));
            args.push(escape_like(&name.to_lowercase()));
        }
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
        let items = stmt
            .query_map(params_from_iter(args.iter()), row_to_item)?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(items)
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

    pub fn clear_all(&self) -> SqliteResult<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute("DELETE FROM media_items", [])?;
        Ok(())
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
}
