//! Lógica pura de la fecha de captura: canonizar una fecha (completa o parcial),
//! desplazarla por un offset con signo y formatearla para el XMP. Nada de I/O ni
//! de base de datos: se prueba sin sembrar archivos ni abrir una conexión.
//!
//! La galería guarda siempre un `created_at` completo —`YYYY-MM-DD HH:MM:SS`—
//! porque es lo que la agrupación por mes, el orden y el rango de fechas esperan.
//! Cuando la persona sólo sabe el año (o el año y el mes), lo que falta se rellena
//! con 01/01 y 00:00:00, y la [`Precision`] recuerda hasta dónde llega lo real
//! para no mostrar un mes o un día inventados.

use chrono::{Datelike, Duration, NaiveDate, NaiveDateTime, NaiveTime};

/// El formato en que la galería guarda `created_at`: fecha y hora naive,
/// ordenable como texto y sin huso horario.
const FMT: &str = "%Y-%m-%d %H:%M:%S";

/// Un offset de hasta ~100 años en segundos. Un desfase de reloj real es de
/// horas o días; esto sólo acota valores absurdos para que la aritmética nunca
/// entre en pánico.
const MAX_OFFSET_SECONDS: i64 = 100 * 366 * 24 * 3_600;

/// Cuánto de la fecha de captura es real.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Precision {
    /// Sólo el año (el mes y el día se rellenaron con enero y el 1).
    Year,
    /// El año y el mes (el día se rellenó con el 1).
    Month,
    /// La fecha completa, con hora.
    Full,
}

impl Precision {
    /// El texto que va en la columna `date_precision`.
    pub fn as_str(self) -> &'static str {
        match self {
            Precision::Year => "year",
            Precision::Month => "month",
            Precision::Full => "full",
        }
    }

    /// La precisión que guarda el valor de la columna `date_precision`; cualquier
    /// otra cosa se toma como completa (es la que no pierde información al mostrarla).
    pub fn from_column(value: &str) -> Precision {
        match value {
            "year" => Precision::Year,
            "month" => Precision::Month,
            _ => Precision::Full,
        }
    }
}

/// Canoniza una fecha que puede venir incompleta a un `created_at` completo más
/// su precisión. Lo que falte se rellena —mes y día con 01, hora con 00:00:00—
/// para que la fecha siga siendo válida para agrupar y ordenar; la precisión
/// recuerda qué se rellenó.
///
/// - `month` None → sólo año, precisión [`Precision::Year`]; `day` debe ser None.
/// - `month` Some, `day` None → año y mes, precisión [`Precision::Month`].
/// - `month` y `day` Some → completa, precisión [`Precision::Full`].
///
/// Devuelve `None` si algo no es una fecha válida (mes fuera de 1..=12, un día
/// que ese mes no tiene, una hora inválida) o si la combinación no tiene sentido
/// (un día sin mes).
pub fn canonical(
    year: i32,
    month: Option<u32>,
    day: Option<u32>,
    hour: u32,
    minute: u32,
    second: u32,
) -> Option<(String, Precision)> {
    let precision = match (month, day) {
        (None, None) => Precision::Year,
        (Some(_), None) => Precision::Month,
        (Some(_), Some(_)) => Precision::Full,
        // Un día sin mes no tiene sentido: no se puede saber de qué mes es.
        (None, Some(_)) => return None,
    };
    let date = NaiveDate::from_ymd_opt(year, month.unwrap_or(1), day.unwrap_or(1))?;
    let time = NaiveTime::from_hms_opt(hour, minute, second)?;
    let dt = NaiveDateTime::new(date, time);
    Some((dt.format(FMT).to_string(), precision))
}

/// Suma los componentes de un offset con signo a un total de segundos. Satura en
/// vez de desbordar: el resultado se acota después en [`shift`], pero esta cuenta
/// nunca entra en pánico aunque le pasen valores absurdos.
pub fn offset_seconds(days: i64, hours: i64, minutes: i64, seconds: i64) -> i64 {
    days.saturating_mul(86_400)
        .saturating_add(hours.saturating_mul(3_600))
        .saturating_add(minutes.saturating_mul(60))
        .saturating_add(seconds)
}

/// Desplaza un `created_at` por un offset en segundos (con signo). El offset es
/// una duración fija —el reloj de la cámara estaba corrido una constante—, así
/// que se suma al tiempo naive sin convertir husos ni aplicar horario de verano:
/// +3 h siempre adelanta tres horas de reloj. El cruce de mes y de año sale de la
/// aritmética de `NaiveDateTime`. Devuelve `None` si el texto no es una fecha
/// válida o si el resultado se sale del rango representable.
pub fn shift(created_at: &str, offset: i64) -> Option<String> {
    let dt = NaiveDateTime::parse_from_str(created_at.trim(), FMT).ok()?;
    let secs = offset.clamp(-MAX_OFFSET_SECONDS, MAX_OFFSET_SECONDS);
    let shifted = dt.checked_add_signed(Duration::seconds(secs))?;
    // El índice guarda el año con cuatro dígitos y el resto del sistema lo exige
    // así (`parseCreatedAt`): un resultado fuera de 1..=9999 se formatearía como
    // `+10000` y no se podría volver a leer, así que se descarta.
    if !(1..=9999).contains(&shifted.year()) {
        return None;
    }
    Some(shifted.format(FMT).to_string())
}

/// Formatea un `created_at` para el XMP según su precisión: ISO 8601, truncado en
/// las fechas parciales (XMP admite `YYYY` y `YYYY-MM`). La completa lleva la `T`
/// entre la fecha y la hora. `None` si el texto no es una fecha válida.
pub fn xmp_datetime(created_at: &str, precision: Precision) -> Option<String> {
    let dt = NaiveDateTime::parse_from_str(created_at.trim(), FMT).ok()?;
    Some(match precision {
        Precision::Year => dt.format("%Y").to_string(),
        Precision::Month => dt.format("%Y-%m").to_string(),
        Precision::Full => dt.format("%Y-%m-%dT%H:%M:%S").to_string(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn la_fecha_completa_se_canoniza_con_precision_completa() {
        assert_eq!(
            canonical(2024, Some(3), Some(15), 10, 30, 5),
            Some(("2024-03-15 10:30:05".to_string(), Precision::Full))
        );
    }

    #[test]
    fn con_solo_el_anio_se_rellena_enero_uno_a_medianoche() {
        assert_eq!(
            canonical(1987, None, None, 0, 0, 0),
            Some(("1987-01-01 00:00:00".to_string(), Precision::Year))
        );
    }

    #[test]
    fn con_anio_y_mes_se_rellena_el_dia_uno() {
        assert_eq!(
            canonical(1987, Some(6), None, 0, 0, 0),
            Some(("1987-06-01 00:00:00".to_string(), Precision::Month))
        );
    }

    #[test]
    fn un_dia_sin_mes_se_rechaza() {
        assert_eq!(canonical(2024, None, Some(15), 0, 0, 0), None);
    }

    #[test]
    fn las_fechas_inexistentes_se_rechazan() {
        assert_eq!(canonical(2024, Some(2), Some(30), 0, 0, 0), None);
        assert_eq!(canonical(2023, Some(2), Some(29), 0, 0, 0), None);
        assert_eq!(canonical(2024, Some(13), None, 0, 0, 0), None);
        assert_eq!(canonical(2024, Some(0), None, 0, 0, 0), None);
        assert_eq!(canonical(2024, Some(4), Some(31), 0, 0, 0), None);
    }

    #[test]
    fn el_29_de_febrero_vale_en_bisiesto() {
        assert_eq!(
            canonical(2024, Some(2), Some(29), 0, 0, 0).map(|(s, _)| s),
            Some("2024-02-29 00:00:00".to_string())
        );
    }

    #[test]
    fn una_hora_invalida_se_rechaza() {
        assert_eq!(canonical(2024, Some(3), Some(15), 24, 0, 0), None);
        assert_eq!(canonical(2024, Some(3), Some(15), 0, 60, 0), None);
        assert_eq!(canonical(2024, Some(3), Some(15), 0, 0, 60), None);
    }

    #[test]
    fn el_offset_suma_los_componentes_con_signo() {
        assert_eq!(offset_seconds(1, 2, 3, 4), 93_784);
        assert_eq!(offset_seconds(-1, 0, 0, 0), -86_400);
        assert_eq!(offset_seconds(0, 3, -30, 0), 9_000);
        assert_eq!(offset_seconds(0, 0, 0, 0), 0);
    }

    #[test]
    fn el_offset_satura_en_vez_de_desbordar() {
        assert_eq!(offset_seconds(i64::MAX, 0, 0, 0), i64::MAX);
        assert_eq!(offset_seconds(i64::MIN, 0, 0, 0), i64::MIN);
        assert_eq!(
            offset_seconds(i64::MAX, i64::MAX, i64::MAX, i64::MAX),
            i64::MAX
        );
    }

    #[test]
    fn el_desplazamiento_suma_horas_en_el_mismo_dia() {
        assert_eq!(
            shift("2024-03-15 10:00:00", 3 * 3_600).as_deref(),
            Some("2024-03-15 13:00:00")
        );
    }

    #[test]
    fn el_desplazamiento_cruza_el_fin_de_mes() {
        assert_eq!(
            shift("2024-01-31 23:00:00", 2 * 3_600).as_deref(),
            Some("2024-02-01 01:00:00")
        );
    }

    #[test]
    fn el_desplazamiento_cruza_el_fin_de_anio_en_los_dos_sentidos() {
        assert_eq!(
            shift("2023-12-31 23:59:59", 1).as_deref(),
            Some("2024-01-01 00:00:00")
        );
        assert_eq!(
            shift("2024-01-01 00:00:00", -1).as_deref(),
            Some("2023-12-31 23:59:59")
        );
    }

    #[test]
    fn el_desplazamiento_respeta_el_bisiesto() {
        assert_eq!(
            shift("2024-02-28 12:00:00", 86_400).as_deref(),
            Some("2024-02-29 12:00:00")
        );
        assert_eq!(
            shift("2023-02-28 12:00:00", 86_400).as_deref(),
            Some("2023-03-01 12:00:00")
        );
    }

    #[test]
    fn el_desplazamiento_con_offset_cero_no_cambia_la_fecha() {
        assert_eq!(
            shift("2024-03-15 10:00:00", 0).as_deref(),
            Some("2024-03-15 10:00:00")
        );
    }

    #[test]
    fn el_desplazamiento_no_depende_del_huso_ni_del_horario_de_verano() {
        // Los mismos resultados con cualquier TZ: la suma es naive. 2024-03-10 es
        // el cambio de horario en EE. UU.; 2024-03-31, en Europa.
        let casos = [
            ("2024-03-10 01:30:00", 86_400, "2024-03-11 01:30:00"),
            ("2024-03-31 01:30:00", 86_400, "2024-04-01 01:30:00"),
            ("2024-11-03 01:30:00", 3_600, "2024-11-03 02:30:00"),
        ];
        let previa = std::env::var("TZ").ok();
        for zona in [
            "UTC",
            "America/Argentina/Buenos_Aires",
            "America/New_York",
            "Europe/Madrid",
        ] {
            // SAFETY: sólo esta prueba toca TZ, y las demás de este módulo no
            // leen la zona horaria porque la aritmética es naive.
            unsafe { std::env::set_var("TZ", zona) };
            for (origen, offset, esperado) in casos {
                assert_eq!(
                    shift(origen, offset).as_deref(),
                    Some(esperado),
                    "con TZ={zona}"
                );
            }
        }
        match previa {
            Some(v) => unsafe { std::env::set_var("TZ", v) },
            None => unsafe { std::env::remove_var("TZ") },
        }
    }

    #[test]
    fn el_desplazamiento_se_recorta_a_cien_anios() {
        let limite = shift("2024-03-15 10:00:00", MAX_OFFSET_SECONDS);
        assert!(limite.is_some());
        // Un offset absurdo da lo mismo que el tope, sin entrar en pánico.
        assert_eq!(shift("2024-03-15 10:00:00", i64::MAX), limite);
        assert_eq!(
            shift("2024-03-15 10:00:00", i64::MIN),
            shift("2024-03-15 10:00:00", -MAX_OFFSET_SECONDS)
        );
        let anio: i32 = limite.unwrap()[..4].parse().unwrap();
        assert!(
            (2120..=2125).contains(&anio),
            "año fuera de lo esperado: {anio}"
        );
    }

    #[test]
    fn el_desplazamiento_de_un_texto_que_no_es_fecha_es_none() {
        assert_eq!(shift("no es una fecha", 60), None);
        assert_eq!(shift("", 60), None);
        assert_eq!(shift("2024-03-15", 60), None);
    }

    #[test]
    fn el_desplazamiento_tolera_espacios_alrededor() {
        assert_eq!(
            shift("  2024-03-15 10:00:00 ", 60).as_deref(),
            Some("2024-03-15 10:01:00")
        );
    }

    #[test]
    fn el_xmp_de_una_fecha_completa_lleva_la_t() {
        assert_eq!(
            xmp_datetime("2024-03-15 10:30:05", Precision::Full).as_deref(),
            Some("2024-03-15T10:30:05")
        );
    }

    #[test]
    fn el_xmp_de_una_fecha_parcial_se_trunca() {
        assert_eq!(
            xmp_datetime("1987-06-01 00:00:00", Precision::Month).as_deref(),
            Some("1987-06")
        );
        assert_eq!(
            xmp_datetime("1987-01-01 00:00:00", Precision::Year).as_deref(),
            Some("1987")
        );
    }

    #[test]
    fn el_xmp_de_un_texto_que_no_es_fecha_es_none() {
        assert_eq!(xmp_datetime("basura", Precision::Full), None);
    }

    #[test]
    fn la_precision_va_y_vuelve_de_la_columna() {
        for p in [Precision::Year, Precision::Month, Precision::Full] {
            assert_eq!(Precision::from_column(p.as_str()), p);
        }
        assert_eq!(Precision::Year.as_str(), "year");
        assert_eq!(Precision::Month.as_str(), "month");
        assert_eq!(Precision::Full.as_str(), "full");
    }

    #[test]
    fn un_valor_desconocido_de_la_columna_se_toma_como_completo() {
        assert_eq!(Precision::from_column("otra-cosa"), Precision::Full);
        assert_eq!(Precision::from_column(""), Precision::Full);
    }

    #[test]
    fn el_desplazamiento_que_pasa_del_anio_9999_es_none() {
        assert_eq!(shift("9999-12-31 23:59:59", 1), None);
        assert_eq!(shift("9999-12-31 00:00:00", 2 * 86_400), None);
    }

    #[test]
    fn el_desplazamiento_que_baja_del_anio_1_es_none() {
        assert_eq!(shift("0001-01-01 00:00:00", -1), None);
    }

    #[test]
    fn el_desplazamiento_en_el_borde_del_rango_sigue_siendo_valido() {
        assert_eq!(
            shift("9999-12-31 23:59:58", 1).as_deref(),
            Some("9999-12-31 23:59:59")
        );
        assert_eq!(
            shift("0001-01-01 00:00:01", -1).as_deref(),
            Some("0001-01-01 00:00:00")
        );
    }
}
