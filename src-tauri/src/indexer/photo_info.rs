//! Los metadatos de una foto que el panel de información del visor muestra:
//! la cámara, la exposición, la fecha, las dimensiones, el tamaño del archivo y
//! la ubicación GPS.
//!
//! El indexador ya lee el EXIF al escanear, pero sólo se queda con la fecha de
//! captura y las coordenadas ([`crate::indexer::scanner`] y
//! [`crate::indexer::gps`]); el resto —marca y modelo, el lente, el tiempo de
//! exposición, la apertura, el ISO, la distancia focal— no se guardaba en
//! ningún lado. Este módulo lo saca a demanda cuando la persona abre el panel,
//! sin tocar el índice: es información para mirar, no para filtrar ni ordenar.
//!
//! La lógica pura de parseo vive en funciones que reciben un [`exif::Value`]
//! —[`ascii_text`], [`first_rational`], [`first_unsigned`], [`first_decimal`]—,
//! así se prueban armando el valor a mano, sin un archivo. [`read_metadata`]
//! las alimenta con los campos del EXIF ya parseado y [`read_photo_metadata`]
//! abre el archivo. El EXIF es entrada no confiable: nada de esto entra en
//! pánico con datos corruptos o ausentes, cada campo que no se entiende queda
//! en `None`.

use crate::indexer::gps::{self, Coordinates};
use crate::indexer::scanner::exif_datetime;
use serde::Serialize;
use std::path::Path;

/// Un racional del EXIF —un par numerador/denominador— tal cual, para que el
/// front decida cómo mostrarlo. El tiempo de exposición es el caso que lo pide:
/// `1/250` se lee mejor como fracción que como `0.004`, y sólo quien formatea
/// sabe si conviene la fracción o el decimal.
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct Rational {
    pub num: u32,
    pub denom: u32,
}

/// Lo que el panel de información muestra de una foto. Todo lo del EXIF es
/// opcional: una captura de pantalla o una imagen editada puede no traer nada,
/// y eso no es un error —el campo simplemente no se muestra—. El tamaño del
/// archivo siempre está (sale del sistema de archivos, no del EXIF).
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PhotoMetadata {
    /// Marca de la cámara (`Make`), p. ej. «Canon».
    pub camera_make: Option<String>,
    /// Modelo de la cámara (`Model`), p. ej. «Canon EOS R5».
    pub camera_model: Option<String>,
    /// Modelo del lente (`LensModel`), si la cámara lo escribió.
    pub lens: Option<String>,
    /// Tiempo de exposición (`ExposureTime`) como racional: `1/250`.
    pub exposure_time: Option<Rational>,
    /// Número f de la apertura (`FNumber`): 2.8 para «f/2.8».
    pub f_number: Option<f64>,
    /// Sensibilidad ISO (`PhotographicSensitivity`).
    pub iso: Option<u32>,
    /// Distancia focal real en milímetros (`FocalLength`).
    pub focal_length: Option<f64>,
    /// Fecha de captura del EXIF (`DateTimeOriginal`…) normalizada a
    /// `YYYY-MM-DD HH:MM:SS`. `None` si el EXIF no la trae.
    pub taken_at: Option<String>,
    /// Ancho en píxeles.
    pub width: Option<u32>,
    /// Alto en píxeles.
    pub height: Option<u32>,
    /// Tamaño del archivo en bytes.
    pub file_size: i64,
    /// Ubicación GPS en grados decimales con signo, si la foto la trae.
    pub coordinates: Option<Coordinates>,
}

/// El primer texto ASCII de un campo, recortado; `None` si el valor no es ASCII
/// o el texto queda vacío. La marca, el modelo y el lente se guardan así.
pub fn ascii_text(value: &exif::Value) -> Option<String> {
    match value {
        exif::Value::Ascii(parts) => parts
            .first()
            .map(|bytes| String::from_utf8_lossy(bytes).trim().to_string())
            .filter(|s| !s.is_empty()),
        _ => None,
    }
}

/// El primer racional de un campo como [`Rational`]; `None` si el valor no es
/// racional, no trae ninguno o el denominador es cero (un dato inválido).
pub fn first_rational(value: &exif::Value) -> Option<Rational> {
    match value {
        exif::Value::Rational(parts) => parts.first().and_then(|r| {
            if r.denom == 0 {
                None
            } else {
                Some(Rational {
                    num: r.num,
                    denom: r.denom,
                })
            }
        }),
        _ => None,
    }
}

/// El primer entero sin signo de un campo (`Short` o `Long`); `None` si el
/// valor no es entero o está vacío. El ISO llega así.
pub fn first_unsigned(value: &exif::Value) -> Option<u32> {
    match value {
        exif::Value::Short(parts) => parts.first().map(|v| u32::from(*v)),
        exif::Value::Long(parts) => parts.first().copied(),
        _ => None,
    }
}

/// El primer número de un campo como `f64`: un racional (apertura, distancia
/// focal) se divide, y un entero se convierte. `None` si el valor no es un
/// número, está vacío, tiene denominador cero o no es finito. La apertura y la
/// distancia focal lo usan.
pub fn first_decimal(value: &exif::Value) -> Option<f64> {
    let n = match value {
        exif::Value::Rational(parts) => {
            let r = parts.first()?;
            if r.denom == 0 {
                return None;
            }
            r.num as f64 / r.denom as f64
        }
        exif::Value::Short(parts) => f64::from(*parts.first()?),
        exif::Value::Long(parts) => *parts.first()? as f64,
        exif::Value::Float(parts) => f64::from(*parts.first()?),
        exif::Value::Double(parts) => *parts.first()?,
        _ => return None,
    };
    if n.is_finite() {
        Some(n)
    } else {
        None
    }
}

/// El valor de un campo del IFD primario, si está presente.
fn field(exif: &exif::Exif, tag: exif::Tag) -> Option<&exif::Value> {
    exif.get_field(tag, exif::In::PRIMARY).map(|f| &f.value)
}

/// Arma los metadatos para mostrar a partir de un EXIF ya parseado. El tamaño
/// del archivo y —como respaldo más fiel— las dimensiones las completa quien
/// abre el archivo ([`read_photo_metadata`]); acá las dimensiones salen del
/// propio EXIF (`PixelXDimension`/`PixelYDimension`), que no siempre están.
pub fn read_metadata(exif: &exif::Exif) -> PhotoMetadata {
    PhotoMetadata {
        camera_make: field(exif, exif::Tag::Make).and_then(ascii_text),
        camera_model: field(exif, exif::Tag::Model).and_then(ascii_text),
        lens: field(exif, exif::Tag::LensModel).and_then(ascii_text),
        exposure_time: field(exif, exif::Tag::ExposureTime).and_then(first_rational),
        f_number: field(exif, exif::Tag::FNumber).and_then(first_decimal),
        iso: field(exif, exif::Tag::PhotographicSensitivity).and_then(first_unsigned),
        focal_length: field(exif, exif::Tag::FocalLength).and_then(first_decimal),
        taken_at: exif_datetime(exif),
        width: field(exif, exif::Tag::PixelXDimension).and_then(first_unsigned),
        height: field(exif, exif::Tag::PixelYDimension).and_then(first_unsigned),
        file_size: 0,
        coordinates: gps::read_coordinates(exif),
    }
}

/// Lee el EXIF de un archivo, o `None` si no se puede abrir o no tiene un EXIF
/// legible. No es un error que falte: una imagen sin EXIF es válida.
fn read_exif(path: &Path) -> Option<exif::Exif> {
    let file = std::fs::File::open(path).ok()?;
    let mut reader = std::io::BufReader::new(file);
    exif::Reader::new().read_from_container(&mut reader).ok()
}

/// Lee todos los metadatos para mostrar de una foto en disco: el EXIF (si lo
/// tiene) más el tamaño del archivo y las dimensiones reales.
///
/// El tamaño sale del sistema de archivos y siempre está. Las dimensiones se
/// prefieren del decodificador ([`image::image_dimensions`], que sólo lee el
/// encabezado), porque son las del píxel real; si el formato no lo soporta
/// (HEIF, RAW) se cae a las del EXIF, que `read_metadata` ya dejó puestas. Una
/// foto que no se puede abrir devuelve metadatos vacíos con tamaño cero, no un
/// error: el panel muestra lo que haya.
pub fn read_photo_metadata(path: &Path) -> PhotoMetadata {
    let mut meta = read_exif(path)
        .as_ref()
        .map(read_metadata)
        .unwrap_or_default();

    meta.file_size = std::fs::metadata(path).map(|m| m.len() as i64).unwrap_or(0);

    if let Ok((w, h)) = image::image_dimensions(path) {
        meta.width = Some(w);
        meta.height = Some(h);
    }

    meta
}

#[cfg(test)]
mod tests {
    use super::*;
    use exif::Value;

    const FIXTURE_GPS: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/gps-sample.jpg");

    fn rational(num: u32, denom: u32) -> Value {
        Value::Rational(vec![exif::Rational { num, denom }])
    }

    // ─── ascii_text ───────────────────────────────────────────────────────

    #[test]
    fn el_texto_ascii_se_devuelve_recortado() {
        let v = Value::Ascii(vec![b"  Canon EOS R5 ".to_vec()]);
        assert_eq!(ascii_text(&v), Some("Canon EOS R5".to_string()));
    }

    #[test]
    fn el_texto_vacio_o_de_solo_espacios_no_es_un_dato() {
        assert_eq!(ascii_text(&Value::Ascii(vec![b"   ".to_vec()])), None);
        assert_eq!(ascii_text(&Value::Ascii(vec![Vec::new()])), None);
        assert_eq!(ascii_text(&Value::Ascii(vec![])), None);
    }

    #[test]
    fn un_valor_que_no_es_texto_no_da_texto() {
        assert_eq!(ascii_text(&Value::Short(vec![100])), None);
        assert_eq!(ascii_text(&rational(1, 2)), None);
    }

    // ─── first_rational ───────────────────────────────────────────────────

    #[test]
    fn el_racional_se_devuelve_tal_cual_sin_dividir() {
        assert_eq!(
            first_rational(&rational(1, 250)),
            Some(Rational { num: 1, denom: 250 })
        );
    }

    #[test]
    fn un_racional_con_denominador_cero_es_invalido() {
        assert_eq!(first_rational(&rational(1, 0)), None);
    }

    #[test]
    fn un_valor_que_no_es_racional_o_esta_vacio_no_da_racional() {
        assert_eq!(first_rational(&Value::Short(vec![1])), None);
        assert_eq!(first_rational(&Value::Rational(vec![])), None);
    }

    // ─── first_unsigned ───────────────────────────────────────────────────

    #[test]
    fn el_iso_llega_como_short_o_como_long() {
        assert_eq!(first_unsigned(&Value::Short(vec![100, 200])), Some(100));
        assert_eq!(first_unsigned(&Value::Long(vec![51_200])), Some(51_200));
    }

    #[test]
    fn un_valor_que_no_es_entero_o_esta_vacio_no_da_entero() {
        assert_eq!(first_unsigned(&Value::Short(vec![])), None);
        assert_eq!(first_unsigned(&Value::Long(vec![])), None);
        assert_eq!(first_unsigned(&rational(1, 1)), None);
        assert_eq!(first_unsigned(&Value::Ascii(vec![b"100".to_vec()])), None);
    }

    // ─── first_decimal ────────────────────────────────────────────────────

    #[test]
    fn el_racional_se_divide_en_decimal() {
        assert_eq!(first_decimal(&rational(14, 5)), Some(2.8));
        assert_eq!(first_decimal(&rational(240, 10)), Some(24.0));
    }

    #[test]
    fn un_decimal_con_denominador_cero_es_invalido() {
        assert_eq!(first_decimal(&rational(14, 0)), None);
    }

    #[test]
    fn los_enteros_y_flotantes_se_convierten_a_decimal() {
        assert_eq!(first_decimal(&Value::Short(vec![50])), Some(50.0));
        assert_eq!(first_decimal(&Value::Long(vec![70_000])), Some(70_000.0));
        assert_eq!(first_decimal(&Value::Double(vec![1.5])), Some(1.5));
        assert_eq!(first_decimal(&Value::Float(vec![0.5])), Some(0.5));
    }

    #[test]
    fn un_decimal_no_finito_o_de_otro_tipo_no_da_numero() {
        assert_eq!(first_decimal(&Value::Double(vec![f64::NAN])), None);
        assert_eq!(first_decimal(&Value::Double(vec![f64::INFINITY])), None);
        assert_eq!(first_decimal(&Value::Rational(vec![])), None);
        assert_eq!(first_decimal(&Value::Ascii(vec![b"2.8".to_vec()])), None);
    }

    // ─── read_metadata ────────────────────────────────────────────────────

    /// Un EXIF armado en memoria (TIFF crudo) con los campos dados, ya parseado:
    /// no hay un fixture con cámara, así que se escribe y se vuelve a leer.
    fn exif_con(campos: Vec<exif::Field>) -> exif::Exif {
        let mut writer = exif::experimental::Writer::new();
        for campo in &campos {
            writer.push_field(campo);
        }
        let mut crudo = std::io::Cursor::new(Vec::new());
        writer.write(&mut crudo, false).unwrap();
        exif::Reader::new().read_raw(crudo.into_inner()).unwrap()
    }

    fn campo(tag: exif::Tag, value: Value) -> exif::Field {
        exif::Field {
            tag,
            ifd_num: exif::In::PRIMARY,
            value,
        }
    }

    #[test]
    fn el_exif_de_una_camara_se_traduce_a_cada_campo_del_panel() {
        let exif = exif_con(vec![
            campo(exif::Tag::Make, Value::Ascii(vec![b"Canon".to_vec()])),
            campo(
                exif::Tag::Model,
                Value::Ascii(vec![b"Canon EOS R5".to_vec()]),
            ),
            campo(
                exif::Tag::LensModel,
                Value::Ascii(vec![b"RF24-70mm F2.8".to_vec()]),
            ),
            campo(exif::Tag::ExposureTime, rational(1, 250)),
            campo(exif::Tag::FNumber, rational(14, 5)),
            campo(exif::Tag::PhotographicSensitivity, Value::Short(vec![400])),
            campo(exif::Tag::FocalLength, rational(24, 1)),
            campo(
                exif::Tag::DateTimeOriginal,
                Value::Ascii(vec![b"2024:03:15 10:30:05".to_vec()]),
            ),
            campo(exif::Tag::PixelXDimension, Value::Long(vec![4000])),
            campo(exif::Tag::PixelYDimension, Value::Long(vec![3000])),
        ]);

        let meta = read_metadata(&exif);

        assert_eq!(meta.camera_make.as_deref(), Some("Canon"));
        assert_eq!(meta.camera_model.as_deref(), Some("Canon EOS R5"));
        assert_eq!(meta.lens.as_deref(), Some("RF24-70mm F2.8"));
        assert_eq!(meta.exposure_time, Some(Rational { num: 1, denom: 250 }));
        assert_eq!(meta.f_number, Some(2.8));
        assert_eq!(meta.iso, Some(400));
        assert_eq!(meta.focal_length, Some(24.0));
        assert_eq!(meta.taken_at.as_deref(), Some("2024-03-15 10:30:05"));
        assert_eq!(meta.width, Some(4000));
        assert_eq!(meta.height, Some(3000));
        assert_eq!(meta.coordinates, None);
    }

    #[test]
    fn un_exif_sin_campos_da_metadatos_vacios() {
        let exif = exif_con(vec![campo(
            exif::Tag::Make,
            Value::Ascii(vec![b"Canon".to_vec()]),
        )]);

        let meta = read_metadata(&exif);

        assert_eq!(meta.camera_make.as_deref(), Some("Canon"));
        assert_eq!(meta.camera_model, None);
        assert_eq!(meta.exposure_time, None);
        assert_eq!(meta.iso, None);
        assert_eq!(meta.taken_at, None);
    }

    // ─── read_photo_metadata ──────────────────────────────────────────────

    #[test]
    fn una_foto_con_gps_da_coordenadas_y_el_tamano_del_archivo() {
        let meta = read_photo_metadata(Path::new(FIXTURE_GPS));
        let c = meta.coordinates.expect("la foto trae GPS");
        assert!((c.lat - -34.6037).abs() < 1e-3, "lat = {}", c.lat);
        assert!((c.lon - -58.3816).abs() < 1e-3, "lon = {}", c.lon);
        let real = std::fs::metadata(FIXTURE_GPS).unwrap().len() as i64;
        assert!(real > 0);
        assert_eq!(meta.file_size, real);
    }

    #[test]
    fn una_foto_sin_tags_de_camara_deja_esos_campos_en_none() {
        let meta = read_photo_metadata(Path::new(FIXTURE_GPS));
        assert_eq!(meta.camera_make, None);
        assert_eq!(meta.camera_model, None);
        assert_eq!(meta.lens, None);
        assert_eq!(meta.exposure_time, None);
        assert_eq!(meta.f_number, None);
        assert_eq!(meta.iso, None);
        assert_eq!(meta.focal_length, None);
    }

    #[test]
    fn un_archivo_inexistente_da_metadatos_vacios_sin_panico() {
        let meta = read_photo_metadata(Path::new("/no/existe/foto.jpg"));
        assert_eq!(meta, PhotoMetadata::default());
        assert_eq!(meta.file_size, 0);
    }

    #[test]
    fn un_archivo_corrupto_da_metadatos_vacios_pero_con_su_tamano() {
        let dir = std::env::temp_dir().join(format!("vg-photo-info-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("roto.jpg");
        std::fs::write(&path, b"esto no es una imagen").unwrap();

        let meta = read_photo_metadata(&path);
        std::fs::remove_dir_all(&dir).ok();

        assert_eq!(meta.coordinates, None);
        assert_eq!(meta.camera_make, None);
        assert_eq!(meta.width, None);
        assert_eq!(meta.file_size, 21);
    }
}
