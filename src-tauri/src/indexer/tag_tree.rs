//! Etiquetas jerárquicas: la lógica pura que interpreta un tag plano como una
//! ruta en un árbol de etiquetas.
//!
//! El almacenamiento no cambia: un tag sigue siendo un `String` y vive en la
//! columna `tags` (JSON) y en el sidecar XMP tal como hasta ahora. La jerarquía
//! es una **convención sobre el texto**: los tramos se separan con `|`, el mismo
//! delimitador que usan digiKam y Lightroom en `lr:hierarchicalSubject`, así una
//! etiqueta jerárquica viaja a esas aplicaciones como una jerarquía de verdad
//! (ver [`crate::indexer::xmp::build_xmp`]). Un tag plano de siempre —sin `|`— es
//! una ruta de un solo nivel y sigue valiendo igual: compatibilidad hacia atrás
//! sin migrar la base.
//!
//! Todo acá es pura: parsea, normaliza, arma el árbol, filtra por descendientes
//! y reescribe (renombrar, fusionar, borrar) sin tocar disco ni base. Quien
//! orquesta la escritura es [`crate::indexer::commands`]; acá sólo se decide qué
//! etiquetas resultan.

use serde::Serialize;
use std::collections::BTreeMap;
use std::collections::HashSet;

/// El separador de la jerarquía dentro de una etiqueta. Es la convención de
/// digiKam y Lightroom en `lr:hierarchicalSubject`; cambiarlo rompería la
/// interoperabilidad y reinterpretaría todas las etiquetas ya guardadas.
pub const TAG_SEPARATOR: char = '|';

/// Normaliza una **ruta** de etiqueta: parte en tramos por el separador, recorta
/// cada tramo, descarta los vacíos y los vuelve a unir. Así `" viaje | japón |
/// tokio "` queda `"viaje|japón|tokio"` y `"viaje||tokio"` queda `"viaje|tokio"`.
/// Una etiqueta plana (sin separador) es una ruta de un nivel y pasa recortada.
/// Devuelve `None` si no queda ningún tramo (la ruta era vacía o toda
/// separadores y espacios).
///
/// No filtra caracteres inválidos de XML: de eso se encarga
/// [`crate::indexer::xmp::normalize_tags`], que corre sobre la etiqueta entera
/// antes (ver [`normalize_tag_list`]). Acá sólo importa la forma de la ruta.
pub fn normalize_tag_path(path: &str) -> Option<String> {
    let joined = path
        .split(TAG_SEPARATOR)
        .map(str::trim)
        .filter(|segment| !segment.is_empty())
        .collect::<Vec<_>>()
        .join(SEP_STR);
    if joined.is_empty() {
        None
    } else {
        Some(joined)
    }
}

/// El separador como `&str`, para `join`.
const SEP_STR: &str = "|";

/// Normaliza una lista de etiquetas combinando las dos reglas: primero el saneo
/// de caracteres y el recorte de la etiqueta entera de
/// [`crate::indexer::xmp::normalize_tags`], y después la normalización por tramos
/// de [`normalize_tag_path`]. Al final deduplica conservando el orden de la
/// primera aparición, porque normalizar las rutas puede volver iguales a dos
/// etiquetas que entraron distintas (`"a| b"` y `"a|b"`), y porque renombrar o
/// fusionar puede hacer que una rama caiga sobre otra que ya existía.
pub fn normalize_tag_list(raw: Vec<String>) -> Vec<String> {
    let cleaned = crate::indexer::xmp::normalize_tags(raw);
    let mut seen = HashSet::new();
    cleaned
        .into_iter()
        .filter_map(|tag| normalize_tag_path(&tag))
        .filter(|tag| seen.insert(tag.clone()))
        .collect()
}

/// Los tramos de una ruta. Sobre una ruta normalizada no hay tramos vacíos; por
/// las dudas se descartan, para que `tag_segments` siga siendo robusta ante una
/// ruta cruda.
pub fn tag_segments(path: &str) -> Vec<&str> {
    path.split(TAG_SEPARATOR)
        .map(str::trim)
        .filter(|segment| !segment.is_empty())
        .collect()
}

/// La hoja de una ruta: el último tramo. `"viaje|japón|tokio"` → `"tokio"`; una
/// etiqueta plana es su propia hoja. Cadena vacía si la ruta no tiene tramos.
pub fn tag_leaf(path: &str) -> &str {
    tag_segments(path).last().copied().unwrap_or("")
}

/// ¿`path` es `ancestor` o cae por debajo de él? `"viaje"` incluye a `"viaje"`,
/// `"viaje|japón"` y `"viaje|japón|tokio"`, pero **no** a `"viajes"`: se exige o
/// bien igualdad, o bien que `path` empiece con `ancestor` seguido del
/// separador, para que un prefijo de texto no cuente como ancestro.
pub fn is_descendant_or_self(path: &str, ancestor: &str) -> bool {
    path == ancestor || path.starts_with(&format!("{ancestor}{TAG_SEPARATOR}"))
}

/// Reescribe **una** etiqueta al renombrar un nodo de `from` a `to`: si la
/// etiqueta es `from` o cae bajo él, se le cambia ese prefijo por `to`
/// conservando la descendencia; si no, queda igual. Es la pieza de un renombrado
/// (`to` nuevo) y de una fusión (`to` ya existente): en los dos casos la rama se
/// mueve, y si el destino ya estaba, [`normalize_tag_list`] las funde al
/// deduplicar.
pub fn rewrite_rename(path: &str, from: &str, to: &str) -> String {
    if path == from {
        to.to_string()
    } else if let Some(rest) = path.strip_prefix(&format!("{from}{TAG_SEPARATOR}")) {
        format!("{to}{TAG_SEPARATOR}{rest}")
    } else {
        path.to_string()
    }
}

/// Aplica un renombrado (o una fusión) a las etiquetas de **una** imagen y
/// devuelve la lista nueva, ya normalizada y deduplicada. Fusionar es renombrar
/// `from` sobre un `to` que ya existe: las dos ramas quedan bajo `to` y los
/// duplicados se colapsan.
///
/// Cada etiqueta se **normaliza antes de comparar**: una etiqueta vieja con otra
/// grafía (`"viaje | japón"`, que el `set_tags` anterior y el escaneo dejan tal
/// cual) se reconoce igual como descendiente de `"viaje"`. El resultado sale en
/// forma canónica, así que `from`/`to` deben venir ya normalizados.
pub fn apply_rename(tags: &[String], from: &str, to: &str) -> Vec<String> {
    let rewritten = tags
        .iter()
        .map(|tag| match normalize_tag_path(tag) {
            Some(canonical) => rewrite_rename(&canonical, from, to),
            None => tag.clone(),
        })
        .collect();
    normalize_tag_list(rewritten)
}

/// Quita una etiqueta y toda su descendencia de las etiquetas de **una** imagen,
/// y devuelve la lista nueva en forma canónica. Borrar `"viaje"` se lleva
/// `"viaje"`, `"viaje|japón"` y `"viaje|japón|tokio"`, pero deja `"viajes"`.
///
/// Compara sobre la forma canónica de cada etiqueta, así que una grafía vieja
/// (`"viaje | japón"`) también se reconoce como descendiente de `"viaje"`.
/// `target` debe venir ya normalizado.
pub fn apply_delete(tags: &[String], target: &str) -> Vec<String> {
    let kept = tags
        .iter()
        .filter(|tag| match normalize_tag_path(tag) {
            Some(canonical) => !is_descendant_or_self(&canonical, target),
            None => true,
        })
        .cloned()
        .collect();
    normalize_tag_list(kept)
}

/// Un nodo del árbol de etiquetas, para el gestor. `path` es la ruta completa
/// (`"viaje|japón"`), `name` la hoja (`"japón"`), `count` cuántas imágenes
/// tienen **exactamente** esta etiqueta —un nodo intermedio que sólo existe
/// porque hay descendientes tiene `count` cero— y `children` sus hijos directos.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct TagNode {
    pub name: String,
    pub path: String,
    pub count: usize,
    pub children: Vec<TagNode>,
}

/// Arma el árbol de etiquetas a partir de pares `(ruta, conteo)`. Cada ruta se
/// normaliza y se descompone en tramos; los nodos intermedios se crean aunque
/// nadie los tenga como etiqueta exacta (quedan con `count` cero). Los hermanos
/// salen ordenados por nombre (`BTreeMap`), de forma determinística, para que el
/// gestor no baile entre lecturas.
pub fn build_tag_tree(tag_counts: &[(String, usize)]) -> Vec<TagNode> {
    #[derive(Default)]
    struct Builder {
        count: usize,
        children: BTreeMap<String, Builder>,
    }

    let mut root = Builder::default();
    for (path, count) in tag_counts {
        let Some(normalized) = normalize_tag_path(path) else {
            continue;
        };
        let mut node = &mut root;
        for segment in normalized.split(TAG_SEPARATOR) {
            node = node.children.entry(segment.to_string()).or_default();
        }
        node.count += *count;
    }

    fn convert(prefix: &str, name: &str, builder: Builder) -> TagNode {
        let path = if prefix.is_empty() {
            name.to_string()
        } else {
            format!("{prefix}{TAG_SEPARATOR}{name}")
        };
        let children = builder
            .children
            .into_iter()
            .map(|(child_name, child)| convert(&path, &child_name, child))
            .collect();
        TagNode {
            name: name.to_string(),
            path,
            count: builder.count,
            children,
        }
    }

    root.children
        .into_iter()
        .map(|(name, child)| convert("", &name, child))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn v(items: &[&str]) -> Vec<String> {
        items.iter().map(|t| t.to_string()).collect()
    }

    fn par(path: &str, count: usize) -> (String, usize) {
        (path.to_string(), count)
    }

    #[test]
    fn normalizar_recorta_cada_tramo() {
        assert_eq!(
            normalize_tag_path("  viaje | japón | tokio "),
            Some("viaje|japón|tokio".to_string())
        );
    }

    #[test]
    fn normalizar_descarta_los_tramos_vacios() {
        assert_eq!(
            normalize_tag_path("viaje||tokio"),
            Some("viaje|tokio".to_string())
        );
        assert_eq!(normalize_tag_path("|viaje|"), Some("viaje".to_string()));
    }

    #[test]
    fn normalizar_una_ruta_sin_tramos_da_none() {
        assert_eq!(normalize_tag_path("  "), None);
        assert_eq!(normalize_tag_path("|"), None);
        assert_eq!(normalize_tag_path(""), None);
    }

    #[test]
    fn un_tag_plano_es_una_ruta_de_un_nivel() {
        assert_eq!(normalize_tag_path("playa"), Some("playa".to_string()));
        assert_eq!(tag_segments("playa"), vec!["playa"]);
        assert_eq!(tag_leaf("playa"), "playa");
    }

    #[test]
    fn los_tramos_y_la_hoja_salen_de_la_ruta() {
        assert_eq!(
            tag_segments("viaje|japón|tokio"),
            vec!["viaje", "japón", "tokio"]
        );
        assert_eq!(tag_leaf("viaje|japón|tokio"), "tokio");
    }

    #[test]
    fn una_ruta_vacia_no_tiene_tramos_ni_hoja() {
        assert!(tag_segments("").is_empty());
        assert!(tag_segments(" | ").is_empty());
        assert_eq!(tag_leaf(""), "");
    }

    #[test]
    fn uno_mismo_y_sus_descendientes_cuelgan_del_ancestro() {
        assert!(is_descendant_or_self("viaje", "viaje"));
        assert!(is_descendant_or_self("viaje|japón", "viaje"));
        assert!(is_descendant_or_self("viaje|japón|tokio", "viaje"));
        assert!(is_descendant_or_self("viaje|japón|tokio", "viaje|japón"));
    }

    #[test]
    fn un_prefijo_de_texto_no_cuenta_como_ancestro() {
        assert!(!is_descendant_or_self("viajes", "viaje"));
        assert!(!is_descendant_or_self("viajes|japón", "viaje"));
        assert!(!is_descendant_or_self("viaje", "viaje|japón"));
        assert!(!is_descendant_or_self("otro|viaje", "viaje"));
    }

    #[test]
    fn la_lista_se_recorta_por_tramo_y_se_deduplica() {
        assert_eq!(normalize_tag_list(v(&["a| b", "a|b"])), v(&["a|b"]));
    }

    #[test]
    fn la_lista_limpia_los_caracteres_invalidos_de_xml() {
        assert_eq!(normalize_tag_list(v(&["a\u{0001}b"])), v(&["ab"]));
        // Un tag que sólo tenía caracteres inválidos desaparece.
        assert_eq!(normalize_tag_list(v(&["\u{0001}", "ok"])), v(&["ok"]));
    }

    #[test]
    fn la_lista_conserva_el_orden_de_primera_aparicion() {
        assert_eq!(
            normalize_tag_list(v(&["c", "a", "c", "b", "a"])),
            v(&["c", "a", "b"])
        );
    }

    #[test]
    fn la_lista_descarta_las_rutas_sin_tramos() {
        assert_eq!(normalize_tag_list(v(&["|", "  ", "x"])), v(&["x"]));
    }

    #[test]
    fn renombrar_cambia_la_etiqueta_exacta() {
        assert_eq!(rewrite_rename("viaje", "viaje", "vacaciones"), "vacaciones");
    }

    #[test]
    fn renombrar_cambia_el_prefijo_y_conserva_la_descendencia() {
        assert_eq!(
            rewrite_rename("viaje|japón", "viaje", "vacaciones"),
            "vacaciones|japón"
        );
        assert_eq!(
            rewrite_rename("viaje|japón|tokio", "viaje|japón", "asia"),
            "asia|tokio"
        );
    }

    #[test]
    fn renombrar_deja_igual_lo_que_no_cuelga_del_origen() {
        assert_eq!(rewrite_rename("viajes", "viaje", "vacaciones"), "viajes");
        assert_eq!(rewrite_rename("playa", "viaje", "vacaciones"), "playa");
        assert_eq!(
            rewrite_rename("otro|viaje", "viaje", "vacaciones"),
            "otro|viaje"
        );
    }

    #[test]
    fn aplicar_el_renombrado_mueve_la_rama_con_su_descendencia() {
        let tags = v(&["viaje|japón|tokio", "playa", "viajes"]);
        assert_eq!(
            apply_rename(&tags, "viaje", "vacaciones"),
            v(&["vacaciones|japón|tokio", "playa", "viajes"])
        );
    }

    #[test]
    fn fusionar_colapsa_los_duplicados_cuando_el_destino_ya_existe() {
        let tags = v(&["viaje|japón", "vacaciones"]);
        assert_eq!(
            apply_rename(&tags, "viaje|japón", "vacaciones"),
            v(&["vacaciones"])
        );
    }

    #[test]
    fn renombrar_conserva_el_orden_de_las_etiquetas() {
        let tags = v(&["z", "viaje", "a"]);
        assert_eq!(apply_rename(&tags, "viaje", "m"), v(&["z", "m", "a"]));
    }

    #[test]
    fn el_destino_se_normaliza_al_renombrar() {
        let tags = v(&["viaje"]);
        assert_eq!(apply_rename(&tags, "viaje", " a | b "), v(&["a|b"]));
    }

    #[test]
    fn borrar_se_lleva_el_nodo_y_su_descendencia() {
        let tags = v(&["viaje", "viaje|japón", "viaje|japón|tokio", "playa"]);
        assert_eq!(apply_delete(&tags, "viaje"), v(&["playa"]));
        assert_eq!(apply_delete(&tags, "viaje|japón"), v(&["viaje", "playa"]));
    }

    #[test]
    fn borrar_deja_las_etiquetas_con_el_mismo_prefijo_de_texto() {
        let tags = v(&["viaje", "viajes", "viajes|japón"]);
        assert_eq!(apply_delete(&tags, "viaje"), v(&["viajes", "viajes|japón"]));
    }

    #[test]
    fn el_arbol_crea_los_nodos_intermedios_con_cuenta_cero() {
        let tree = build_tag_tree(&[par("viaje|japón", 3)]);
        assert_eq!(tree.len(), 1);
        let root = &tree[0];
        assert_eq!(root.name, "viaje");
        assert_eq!(root.path, "viaje");
        assert_eq!(root.count, 0);
        assert_eq!(root.children.len(), 1);
        let child = &root.children[0];
        assert_eq!(child.name, "japón");
        assert_eq!(child.path, "viaje|japón");
        assert_eq!(child.count, 3);
        assert!(child.children.is_empty());
    }

    #[test]
    fn el_arbol_cuenta_exacto_en_cada_nivel() {
        let tree = build_tag_tree(&[
            par("viaje", 2),
            par("viaje|japón", 5),
            par("viaje|japón|tokio", 1),
        ]);
        assert_eq!(tree[0].count, 2);
        assert_eq!(tree[0].children[0].count, 5);
        assert_eq!(tree[0].children[0].children[0].count, 1);
    }

    #[test]
    fn el_arbol_ordena_a_los_hermanos_por_nombre() {
        let tree = build_tag_tree(&[
            par("zeta", 1),
            par("viaje|tokio", 1),
            par("viaje|beijing", 1),
            par("alfa", 1),
        ]);
        let raices: Vec<&str> = tree.iter().map(|n| n.name.as_str()).collect();
        assert_eq!(raices, vec!["alfa", "viaje", "zeta"]);
        let hijos: Vec<&str> = tree[1].children.iter().map(|n| n.name.as_str()).collect();
        assert_eq!(hijos, vec!["beijing", "tokio"]);
    }

    #[test]
    fn el_arbol_suma_las_rutas_que_normalizan_igual_y_salta_las_vacias() {
        let tree = build_tag_tree(&[par("a| b", 1), par("a|b", 2), par("|", 9)]);
        assert_eq!(tree.len(), 1);
        assert_eq!(tree[0].children[0].path, "a|b");
        assert_eq!(tree[0].children[0].count, 3);
    }

    #[test]
    fn un_arbol_sin_etiquetas_esta_vacio() {
        assert!(build_tag_tree(&[]).is_empty());
    }

    #[test]
    fn borrar_reconoce_una_grafia_vieja_y_devuelve_forma_canonica() {
        let tags = v(&["viaje | japón", "playa | sol"]);
        assert_eq!(apply_delete(&tags, "viaje"), v(&["playa|sol"]));
    }

    #[test]
    fn renombrar_reconoce_una_grafia_vieja() {
        let tags = v(&["viaje | japón"]);
        assert_eq!(apply_rename(&tags, "viaje", "x"), v(&["x|japón"]));
    }
}
