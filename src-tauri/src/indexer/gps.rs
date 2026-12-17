//! Ubicación GPS de una foto a partir de su EXIF.
//!
//! El EXIF guarda la latitud y la longitud como tres racionales —grados,
//! minutos y segundos— más una referencia de hemisferio (`N`/`S` para la
//! latitud, `E`/`W` para la longitud). El mapa, en cambio, necesita un único
//! número con signo por eje: grados decimales, negativos al sur y al oeste.
//! Este módulo hace esa conversión.
//!
//! El núcleo —[`dms_to_decimal`]— es una función pura: recibe los tres
//! racionales y la referencia, y no toca ni el disco ni el crate de EXIF, así
//! que se prueba directo. [`read_coordinates`] la alimenta con lo que haya en
//! el EXIF ya leído, y [`read_gps`] abre el archivo. El EXIF es entrada no
//! confiable —son archivos que la persona puede haber recibido de cualquier
//! lado—, así que nada de esto entra en pánico con datos corruptos: una foto
//! sin GPS, con racionales inválidos o con una referencia rara da «sin
//! ubicación» (`None`), nunca un error.

use std::path::Path;

/// Un punto en grados decimales con signo: la latitud es negativa al sur y la
/// longitud negativa al oeste. Es lo que el mapa dibuja como un pin.
#[derive(Debug, Clone, Copy, PartialEq, serde::Serialize)]
pub struct Coordinates {
    pub lat: f64,
    pub lon: f64,
}

/// El eje de una coordenada. Fija qué referencias de hemisferio son válidas
/// —`N`/`S` para la latitud, `E`/`W` para la longitud— y el máximo geográfico
/// de cada una: 90° la latitud, 180° la longitud.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Axis {
    Latitude,
    Longitude,
}

impl Axis {
    fn max(self) -> f64 {
        match self {
            Axis::Latitude => 90.0,
            Axis::Longitude => 180.0,
        }
    }
}

/// Convierte una coordenada en grados/minutos/segundos a grados decimales con
/// signo.
///
/// `dms` son los tres racionales del EXIF como pares `(numerador,
/// denominador)`: grados, minutos y segundos. `axis` dice si es una latitud o
/// una longitud, lo que fija las referencias válidas y el máximo. `reference`
/// es la letra del hemisferio (sin distinguir mayúsculas ni espacios); `S` y
/// `W` dan un resultado negativo.
///
/// Devuelve `None` cuando el dato no sirve, en vez de inventar un punto:
/// - algún denominador es cero (un racional inválido);
/// - la referencia no corresponde al eje (`N`/`S` en una latitud, `E`/`W` en
///   una longitud); cualquier otra letra, o una del eje contrario, se rechaza;
/// - la magnitud se va del rango geográfico del eje (más de 90° en latitud, más
///   de 180° en longitud) o no es finita.
pub fn dms_to_decimal(dms: [(u32, u32); 3], axis: Axis, reference: &str) -> Option<f64> {
    let degrees = ratio(dms[0])?;
    let minutes = ratio(dms[1])?;
    let seconds = ratio(dms[2])?;
    let magnitude = degrees + minutes / 60.0 + seconds / 3600.0;

    // La referencia tiene que corresponder al eje: `N`/`S` sólo valen como
    // latitud y `E`/`W` sólo como longitud. Una referencia cambiada —una latitud
    // marcada «E», por ejemplo— es un EXIF corrupto y no se muestra. El eje, de
    // paso, fija el signo y el máximo válido.
    let sign = match (axis, reference.trim().to_ascii_uppercase().as_str()) {
        (Axis::Latitude, "N") => 1.0,
        (Axis::Latitude, "S") => -1.0,
        (Axis::Longitude, "E") => 1.0,
        (Axis::Longitude, "W") => -1.0,
        _ => return None,
    };

    if !magnitude.is_finite() || magnitude > axis.max() {
        return None;
    }
    Some(sign * magnitude)
}

/// Un racional del EXIF como `f64`, o `None` si el denominador es cero. El
/// crate expone `Rational::to_f64`, pero con denominador cero devuelve infinito
/// en silencio; acá eso es un dato inválido, no un número.
fn ratio((num, denom): (u32, u32)) -> Option<f64> {
    if denom == 0 {
        None
    } else {
        Some(num as f64 / denom as f64)
    }
}

/// Lee la ubicación GPS de un EXIF ya parseado.
///
/// Toma la latitud y la longitud —cada una con sus tres racionales y su
/// referencia— y las combina con [`dms_to_decimal`]. Si falta cualquiera de las
/// cuatro piezas, o alguna no tiene la forma esperada, devuelve `None`: la foto
/// no es geolocalizada y no va al mapa.
///
/// El punto `(0, 0)` exacto se descarta: muchas cámaras escriben ceros cuando
/// no llegaron a fijar el GPS, y eso no es una foto sacada en la isla nula sino
/// una sin ubicación real.
pub fn read_coordinates(exif: &exif::Exif) -> Option<Coordinates> {
    let lat = read_axis(
        exif,
        exif::Tag::GPSLatitude,
        exif::Tag::GPSLatitudeRef,
        Axis::Latitude,
    )?;
    let lon = read_axis(
        exif,
        exif::Tag::GPSLongitude,
        exif::Tag::GPSLongitudeRef,
        Axis::Longitude,
    )?;
    if lat == 0.0 && lon == 0.0 {
        return None;
    }
    Some(Coordinates { lat, lon })
}

/// Un eje (latitud o longitud): sus tres racionales más su referencia,
/// convertidos a grados decimales. `None` si falta el valor o la referencia, o
/// si no tienen la forma esperada.
fn read_axis(
    exif: &exif::Exif,
    value_tag: exif::Tag,
    ref_tag: exif::Tag,
    axis: Axis,
) -> Option<f64> {
    let field = exif.get_field(value_tag, exif::In::PRIMARY)?;
    let dms = match &field.value {
        exif::Value::Rational(parts) if parts.len() == 3 => [
            (parts[0].num, parts[0].denom),
            (parts[1].num, parts[1].denom),
            (parts[2].num, parts[2].denom),
        ],
        _ => return None,
    };
    let reference = reference_letter(exif, ref_tag)?;
    dms_to_decimal(dms, axis, &reference)
}

/// La letra del hemisferio de un campo de referencia GPS (`GPSLatitudeRef` o
/// `GPSLongitudeRef`), que el EXIF guarda como ASCII. `None` si el campo falta
/// o no es ASCII.
fn reference_letter(exif: &exif::Exif, ref_tag: exif::Tag) -> Option<String> {
    let field = exif.get_field(ref_tag, exif::In::PRIMARY)?;
    match &field.value {
        exif::Value::Ascii(parts) => parts
            .first()
            .map(|bytes| String::from_utf8_lossy(bytes).trim().to_string()),
        _ => None,
    }
}

/// Lee la ubicación GPS del EXIF de una imagen en disco. `None` si el archivo
/// no se puede abrir, no tiene EXIF legible o no trae una ubicación válida.
pub fn read_gps(path: &Path) -> Option<Coordinates> {
    let file = std::fs::File::open(path).ok()?;
    let mut reader = std::io::BufReader::new(file);
    let exif = exif::Reader::new().read_from_container(&mut reader).ok()?;
    read_coordinates(&exif)
}

#[cfg(test)]
mod tests {
    use super::*;

    const FIXTURE: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/gps-sample.jpg");

    const EPS: f64 = 1e-4;

    fn cerca(a: f64, b: f64) -> bool {
        (a - b).abs() < EPS
    }

    #[test]
    fn el_norte_da_latitud_positiva() {
        let v = dms_to_decimal([(34, 1), (36, 1), (0, 1)], Axis::Latitude, "N").unwrap();
        assert!(cerca(v, 34.6));
    }

    #[test]
    fn el_sur_da_latitud_negativa() {
        let v = dms_to_decimal([(34, 1), (36, 1), (0, 1)], Axis::Latitude, "S").unwrap();
        assert!(cerca(v, -34.6));
    }

    #[test]
    fn el_este_da_longitud_positiva() {
        let v = dms_to_decimal([(58, 1), (30, 1), (0, 1)], Axis::Longitude, "E").unwrap();
        assert!(cerca(v, 58.5));
    }

    #[test]
    fn el_oeste_da_longitud_negativa() {
        let v = dms_to_decimal([(58, 1), (30, 1), (0, 1)], Axis::Longitude, "W").unwrap();
        assert!(cerca(v, -58.5));
    }

    #[test]
    fn los_minutos_y_segundos_no_enteros_se_suman_bien() {
        // 34° 36' 13.32" = 34 + 36/60 + 13.32/3600 = 34.6037
        let v = dms_to_decimal([(34, 1), (36, 1), (1332, 100)], Axis::Latitude, "S").unwrap();
        assert!(cerca(v, -34.6037));
        // Minutos fraccionarios: 10° 30.5' = 10.508333...
        let v = dms_to_decimal([(10, 1), (61, 2), (0, 1)], Axis::Latitude, "N").unwrap();
        assert!(cerca(v, 10.508333));
        // Grados con denominador distinto de 1.
        let v = dms_to_decimal([(45, 2), (0, 1), (0, 1)], Axis::Latitude, "N").unwrap();
        assert!(cerca(v, 22.5));
    }

    #[test]
    fn un_denominador_cero_no_da_ubicacion() {
        assert_eq!(
            dms_to_decimal([(34, 0), (36, 1), (0, 1)], Axis::Latitude, "N"),
            None
        );
        assert_eq!(
            dms_to_decimal([(34, 1), (36, 0), (0, 1)], Axis::Latitude, "N"),
            None
        );
        assert_eq!(
            dms_to_decimal([(34, 1), (36, 1), (5, 0)], Axis::Latitude, "N"),
            None
        );
        // 0/0 no es un número: no puede colarse como un punto válido.
        assert_eq!(
            dms_to_decimal([(0, 0), (0, 1), (0, 1)], Axis::Latitude, "N"),
            None
        );
    }

    #[test]
    fn una_referencia_invalida_o_vacia_no_da_ubicacion() {
        assert_eq!(
            dms_to_decimal([(34, 1), (36, 1), (0, 1)], Axis::Latitude, ""),
            None
        );
        assert_eq!(
            dms_to_decimal([(34, 1), (36, 1), (0, 1)], Axis::Latitude, "X"),
            None
        );
        assert_eq!(
            dms_to_decimal([(34, 1), (36, 1), (0, 1)], Axis::Latitude, "NN"),
            None
        );
        assert_eq!(
            dms_to_decimal([(34, 1), (36, 1), (0, 1)], Axis::Latitude, "  "),
            None
        );
    }

    #[test]
    fn una_referencia_del_eje_contrario_no_da_ubicacion() {
        // Una latitud marcada «E» o «W» (o una longitud marcada «N» o «S») es un
        // EXIF corrupto: antes se aceptaba y 100° con «E» daba una latitud 100.
        let dms = [(100, 1), (0, 1), (0, 1)];
        assert_eq!(dms_to_decimal(dms, Axis::Latitude, "E"), None);
        assert_eq!(dms_to_decimal(dms, Axis::Latitude, "W"), None);
        assert_eq!(dms_to_decimal(dms, Axis::Longitude, "N"), None);
        assert_eq!(dms_to_decimal(dms, Axis::Longitude, "S"), None);
        // Aunque la magnitud sea válida en ambos ejes, la letra sigue mandando.
        let dms = [(10, 1), (0, 1), (0, 1)];
        assert_eq!(dms_to_decimal(dms, Axis::Latitude, "E"), None);
        assert_eq!(dms_to_decimal(dms, Axis::Longitude, "S"), None);
        // Y la letra correcta de cada eje sigue valiendo.
        assert!(dms_to_decimal(dms, Axis::Latitude, "N").is_some());
        assert!(dms_to_decimal(dms, Axis::Longitude, "W").is_some());
    }

    #[test]
    fn la_referencia_no_distingue_mayusculas_ni_espacios() {
        let sur = dms_to_decimal([(34, 1), (0, 1), (0, 1)], Axis::Latitude, " s ").unwrap();
        assert!(cerca(sur, -34.0));
        let oeste = dms_to_decimal([(58, 1), (0, 1), (0, 1)], Axis::Longitude, "w").unwrap();
        assert!(cerca(oeste, -58.0));
        let este = dms_to_decimal([(58, 1), (0, 1), (0, 1)], Axis::Longitude, "e").unwrap();
        assert!(cerca(este, 58.0));
    }

    #[test]
    fn una_latitud_o_longitud_fuera_de_rango_no_da_ubicacion() {
        assert_eq!(
            dms_to_decimal([(91, 1), (0, 1), (0, 1)], Axis::Latitude, "N"),
            None
        );
        assert_eq!(
            dms_to_decimal([(91, 1), (0, 1), (0, 1)], Axis::Latitude, "S"),
            None
        );
        assert_eq!(
            dms_to_decimal([(181, 1), (0, 1), (0, 1)], Axis::Longitude, "E"),
            None
        );
        assert_eq!(
            dms_to_decimal([(181, 1), (0, 1), (0, 1)], Axis::Longitude, "W"),
            None
        );
        // 90° justo en latitud sí es válido; 90° con minutos ya no.
        assert!(dms_to_decimal([(90, 1), (0, 1), (0, 1)], Axis::Latitude, "N").is_some());
        assert_eq!(
            dms_to_decimal([(90, 1), (1, 1), (0, 1)], Axis::Latitude, "N"),
            None
        );
        // 100° es válido como longitud pero no como latitud.
        assert!(dms_to_decimal([(100, 1), (0, 1), (0, 1)], Axis::Longitude, "E").is_some());
        assert_eq!(
            dms_to_decimal([(100, 1), (0, 1), (0, 1)], Axis::Latitude, "N"),
            None
        );
    }

    #[test]
    fn leer_la_foto_de_muestra_da_el_obelisco() {
        let c = read_gps(Path::new(FIXTURE)).expect("la foto de muestra tiene GPS");
        assert!(cerca(c.lat, -34.6037), "lat = {}", c.lat);
        assert!(cerca(c.lon, -58.3816), "lon = {}", c.lon);
    }

    #[test]
    fn el_exif_ya_parseado_da_las_mismas_coordenadas() {
        let file = std::fs::File::open(FIXTURE).unwrap();
        let exif = exif::Reader::new()
            .read_from_container(&mut std::io::BufReader::new(file))
            .unwrap();
        let c = read_coordinates(&exif).expect("la foto de muestra tiene GPS");
        assert!(cerca(c.lat, -34.6037));
        assert!(cerca(c.lon, -58.3816));
    }

    #[test]
    fn una_imagen_sin_exif_no_da_ubicacion_ni_rompe() {
        let dir = std::env::temp_dir().join(format!("vasak-gallery-gps-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("sin-gps.png");
        let img = image::ImageBuffer::from_fn(8, 8, |_, _| image::Rgb([10u8, 20, 30]));
        image::DynamicImage::ImageRgb8(img).save(&path).unwrap();

        assert_eq!(read_gps(&path), None);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn un_archivo_inexistente_o_corrupto_no_da_ubicacion_ni_rompe() {
        assert_eq!(read_gps(Path::new("/no/existe/foto.jpg")), None);

        let dir =
            std::env::temp_dir().join(format!("vasak-gallery-gps-bad-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("roto.jpg");
        std::fs::write(&path, b"esto no es una imagen").unwrap();
        assert_eq!(read_gps(&path), None);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
