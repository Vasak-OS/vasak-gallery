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
pub fn apply_rename(tags: &[String], from: &str, to: &str) -> Vec<String> {
    let rewritten = tags
        .iter()
        .map(|tag| rewrite_rename(tag, from, to))
        .collect();
    normalize_tag_list(rewritten)
}

/// Quita una etiqueta y toda su descendencia de las etiquetas de **una** imagen.
/// Borrar `"viaje"` se lleva `"viaje"`, `"viaje|japón"` y `"viaje|japón|tokio"`,
/// pero deja `"viajes"`.
pub fn apply_delete(tags: &[String], target: &str) -> Vec<String> {
    tags.iter()
        .filter(|tag| !is_descendant_or_self(tag, target))
        .cloned()
        .collect()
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
