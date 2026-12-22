//! Lógica pura de los álbumes, sin base de datos: hoy, la normalización del
//! nombre. Vive aparte para poder probarla sin montar nada, igual que
//! `tag_tree` con las etiquetas.

/// Deja el nombre de un álbum en forma canónica: recorta los espacios de los
/// extremos y colapsa los internos a uno solo, para que `"  Viaje   2024 "` y
/// `"Viaje 2024"` sean el mismo nombre y no dos que se ven igual. Devuelve `None`
/// si no queda nada —un nombre en blanco no nombra un álbum—, que el comando
/// traduce a un error en vez de crear un álbum sin título.
pub fn normalize_album_name(name: &str) -> Option<String> {
    let normalized = name.split_whitespace().collect::<Vec<_>>().join(" ");
    if normalized.is_empty() {
        None
    } else {
        Some(normalized)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recorta_los_extremos() {
        assert_eq!(normalize_album_name("  Viaje  ").as_deref(), Some("Viaje"));
    }

    #[test]
    fn colapsa_los_espacios_internos() {
        assert_eq!(
            normalize_album_name("Viaje   a    Japón").as_deref(),
            Some("Viaje a Japón")
        );
    }

    #[test]
    fn un_nombre_en_blanco_no_es_un_nombre() {
        assert_eq!(normalize_album_name(""), None);
        assert_eq!(normalize_album_name("    "), None);
        assert_eq!(normalize_album_name("\t\n "), None);
    }

    #[test]
    fn conserva_las_mayusculas_y_los_acentos() {
        assert_eq!(
            normalize_album_name(" Álbum  de  Ñandú ").as_deref(),
            Some("Álbum de Ñandú")
        );
    }

    #[test]
    fn los_espacios_raros_tambien_se_colapsan() {
        assert_eq!(
            normalize_album_name("a\t\nb\u{a0}c").as_deref(),
            Some("a b c")
        );
    }
}
