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

/// Convierte una coordenada en grados/minutos/segundos a grados decimales con
/// signo.
///
/// `dms` son los tres racionales del EXIF como pares `(numerador,
/// denominador)`: grados, minutos y segundos. `reference` es la letra del
/// hemisferio (`N`, `S`, `E` o `W`, sin distinguir mayúsculas ni espacios);
/// `S` y `W` dan un resultado negativo.
///
/// Devuelve `None` cuando el dato no sirve, en vez de inventar un punto:
/// - algún denominador es cero (un racional inválido);
/// - la referencia no es una de las cuatro letras;
/// - la magnitud se va del rango geográfico que admite esa referencia (más de
///   90° en latitud, más de 180° en longitud) o no es finita.
pub fn dms_to_decimal(dms: [(u32, u32); 3], reference: &str) -> Option<f64> {
    let degrees = ratio(dms[0])?;
    let minutes = ratio(dms[1])?;
    let seconds = ratio(dms[2])?;
    let magnitude = degrees + minutes / 60.0 + seconds / 3600.0;

    // La referencia fija el signo y, de paso, cuál es el máximo válido: una
    // latitud no pasa de 90° y una longitud no pasa de 180°. Un valor fuera de
    // rango es un EXIF corrupto y no se muestra.
    let (sign, max) = match reference.trim().to_ascii_uppercase().as_str() {
        "N" => (1.0, 90.0),
        "S" => (-1.0, 90.0),
        "E" => (1.0, 180.0),
        "W" => (-1.0, 180.0),
        _ => return None,
    };

    if !magnitude.is_finite() || magnitude > max {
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
    let lat = read_axis(exif, exif::Tag::GPSLatitude, exif::Tag::GPSLatitudeRef)?;
    let lon = read_axis(exif, exif::Tag::GPSLongitude, exif::Tag::GPSLongitudeRef)?;
    if lat == 0.0 && lon == 0.0 {
        return None;
    }
    Some(Coordinates { lat, lon })
}

/// Un eje (latitud o longitud): sus tres racionales más su referencia,
/// convertidos a grados decimales. `None` si falta el valor o la referencia, o
/// si no tienen la forma esperada.
fn read_axis(exif: &exif::Exif, value_tag: exif::Tag, ref_tag: exif::Tag) -> Option<f64> {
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
    dms_to_decimal(dms, &reference)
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
