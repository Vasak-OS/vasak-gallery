//! Metadata XMP en sidecar: puntaje (0–5) y etiquetas por imagen, guardados en
//! un archivo `.xmp` junto a la foto. Es el formato estándar y portable que
//! leen otras aplicaciones (digiKam, Lightroom): así el puntaje y los tags
//! viajan con la foto y no quedan atrapados en el índice de la galería.
//!
//! La lógica pura —armar el documento XMP y volver a leerlo— está separada del
//! I/O de archivos a propósito: `build_xmp` y `parse_xmp` no tocan el disco, se
//! prueban sin sembrar archivos, y el I/O (`read_sidecar`, `write_sidecar`) sólo
//! orquesta leer/escribir y delega el formato en ellas.

use quick_xml::escape::escape;
use quick_xml::events::{BytesRef, Event};
use quick_xml::name::QName;
use quick_xml::Reader;
use serde::{Deserialize, Serialize};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

/// Los namespaces XMP, con sus URIs canónicas. Son los que espera cualquier
/// lector de XMP; cambiarlos rompe la interoperabilidad.
const NS_RDF: &str = "http://www.w3.org/1999/02/22-rdf-syntax-ns#";
const NS_XMP: &str = "http://ns.adobe.com/xap/1.0/";
const NS_DC: &str = "http://purl.org/dc/elements/1.1/";
const NS_LR: &str = "http://ns.adobe.com/lightroom/1.0/";

/// El puntaje y las etiquetas de una imagen, tal como viven en el sidecar.
/// `rating` es `None` cuando la imagen no tiene puntaje asignado; `Some(0)` es
/// un puntaje explícito de cero estrellas, distinto de «sin puntaje».
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct XmpMetadata {
    pub rating: Option<u8>,
    pub tags: Vec<String>,
}

/// El nombre local de un elemento o atributo, sin el prefijo del namespace
/// (`xmp:Rating` → `Rating`). El parser compara por nombre local para ser
/// tolerante con el prefijo que use cada aplicación.
fn local_name(name: QName) -> String {
    let local = name.local_name();
    let local: &str = local.as_ref();
    local.to_string()
}

/// El contenido de texto de un nodo, decodificado a `String`. Sólo se
/// desescapan las entidades predefinidas de XML (`&amp;`, `&lt;`, …): quick-xml
/// no expande las entidades del DTD, y así se mantiene, para no exponerse a un
/// XMP con entidades maliciosas. Si algo no desescapa, se usa el texto crudo.
fn decode_text(text: &quick_xml::events::BytesText) -> String {
    // En quick-xml 0.42 el contenido ya es `str`, pero todavía escapado.
    let raw: &str = text.as_ref();
    match quick_xml::escape::unescape(raw) {
        Ok(unescaped) => unescaped.into_owned(),
        Err(_) => raw.to_string(),
    }
}

/// Resuelve una referencia de entidad (`&…;`) a su carácter. En quick-xml 0.42
/// las entidades de un texto llegan como `Event::GeneralRef` aparte del
/// `Event::Text`, no mezcladas adentro: sin esto, un tag `a&b` se parte en dos.
///
/// Se resuelven las referencias numéricas (`&#49;`, `&#x30;`) y las cinco
/// entidades predefinidas de XML. Cualquier otra entidad —las que define un DTD—
/// **no se expande** y se descarta: es deliberado, para no exponerse a un XMP
/// con entidades maliciosas (la misma política que tiene quick-xml por omisión).
fn resolve_entity(reference: &BytesRef) -> Option<char> {
    match reference.resolve_char_ref() {
        Ok(Some(ch)) => Some(ch),
        Ok(None) => match &**reference {
            "amp" => Some('&'),
            "lt" => Some('<'),
            "gt" => Some('>'),
            "quot" => Some('"'),
            "apos" => Some('\''),
            _ => None,
        },
        Err(_) => None,
    }
}

/// Un puntaje válido es un entero de 0 a 5; cualquier otra cosa (texto, fuera de
/// rango, negativo) se descarta.
fn parse_rating(value: &str) -> Option<u8> {
    match value.trim().parse::<i64>() {
        Ok(n) if (0..=5).contains(&n) => Some(n as u8),
        _ => None,
    }
}

/// ¿El carácter está permitido en XML 1.0? Son los de la producción `Char`:
/// tab, salto de línea y retorno, y el resto de los puntos de código salvo los
/// de control y los que XML nunca admite. Un tag con uno de los excluidos
/// produciría un XMP que un lector conforme rechaza, así que se descartan.
fn is_xml_char(c: char) -> bool {
    matches!(c,
        '\u{09}' | '\u{0A}' | '\u{0D}'
        | '\u{20}'..='\u{D7FF}'
        | '\u{E000}'..='\u{FFFD}'
        | '\u{10000}'..='\u{10FFFF}')
}

/// Deja los tags en forma canónica: sin caracteres que XML no admite, luego
/// recortados, sin vacíos y sin duplicados, conservando el orden de la primera
/// aparición.
pub fn normalize_tags(tags: Vec<String>) -> Vec<String> {
    let mut seen = std::collections::HashSet::new();
    tags.into_iter()
        .map(|t| t.chars().filter(|c| is_xml_char(*c)).collect::<String>())
        .map(|t| t.trim().to_string())
        .filter(|t| !t.is_empty())
        .filter(|t| seen.insert(t.clone()))
        .collect()
}

/// Un bloque `rdf:Bag` con un `rdf:li` por tag, usado tanto para `dc:subject`
/// como para `lr:hierarchicalSubject`. El texto de cada tag se escapa.
fn bag_block(element: &str, items: &[String]) -> String {
    let mut s = format!("   <{element}>\n    <rdf:Bag>\n");
    for item in items {
        s.push_str(&format!("     <rdf:li>{}</rdf:li>\n", escape(item)));
    }
    s.push_str(&format!("    </rdf:Bag>\n   </{element}>\n"));
    s
}

/// Arma el documento XMP que otras aplicaciones leen como sidecar. Escribe el
/// puntaje sólo si hay uno, y los tags en `dc:subject` y `lr:hierarchicalSubject`
/// (los mismos planos; las jerarquías con `|` se respetan tal cual vinieran).
pub fn build_xmp(meta: &XmpMetadata) -> String {
    let mut body = String::new();
    if let Some(rating) = meta.rating {
        let rating = rating.min(5);
        body.push_str(&format!("   <xmp:Rating>{rating}</xmp:Rating>\n"));
    }
    if !meta.tags.is_empty() {
        body.push_str(&bag_block("dc:subject", &meta.tags));
        body.push_str(&bag_block("lr:hierarchicalSubject", &meta.tags));
    }

    format!(
        "<?xpacket begin=\"\u{feff}\" id=\"W5M0MpCehiHzreSzNTczkc9d\"?>\n\
<x:xmpmeta xmlns:x=\"adobe:ns:meta/\">\n\
 <rdf:RDF xmlns:rdf=\"{NS_RDF}\">\n\
  <rdf:Description rdf:about=\"\"\n\
    xmlns:xmp=\"{NS_XMP}\"\n\
    xmlns:dc=\"{NS_DC}\"\n\
    xmlns:lr=\"{NS_LR}\">\n\
{body}  </rdf:Description>\n\
 </rdf:RDF>\n\
</x:xmpmeta>\n\
<?xpacket end=\"w\"?>\n"
    )
}

/// Busca un puntaje entre los atributos de un elemento (digiKam escribe
/// `xmp:Rating` como atributo de `rdf:Description` en algunas versiones).
fn rating_from_attrs(start: &quick_xml::events::BytesStart) -> Option<u8> {
    for attr in start.attributes().flatten() {
        if local_name(attr.key) == "Rating" {
            // El valor de un puntaje es numérico: no necesita desescaparse.
            if let Some(rating) = parse_rating(attr.value.as_ref()) {
                return Some(rating);
            }
        }
    }
    None
}

/// Lee puntaje y tags de un documento XMP. Es tolerante a propósito:
///
/// - el puntaje se toma tanto si `xmp:Rating` viene como atributo de
///   `rdf:Description` como si viene como elemento hijo (las dos formas que usa
///   digiKam según la versión);
/// - los tags salen de `dc:subject`, y si ahí no hay, de `lr:hierarchicalSubject`;
/// - lo que no se entiende se ignora en vez de romper.
///
/// No se habilita la expansión de entidades del parser: quick-xml no la hace por
/// omisión y así se mantiene, para no exponerse a un XMP malicioso con entidades.
pub fn parse_xmp(xml: &str) -> XmpMetadata {
    let mut reader = Reader::from_str(xml);

    let mut rating: Option<u8> = None;
    let mut tags: Vec<String> = Vec::new();
    let mut hierarchical: Vec<String> = Vec::new();

    // En qué contenedor de tags y en qué texto estamos parados.
    let mut in_subject = false;
    let mut in_hierarchical = false;
    let mut in_li = false;
    let mut in_rating_elem = false;
    // El texto de un `rdf:li` se arma por tramos: el `Event::Text` y las
    // entidades (`Event::GeneralRef`) llegan por separado y van al mismo buffer,
    // que se vuelca cuando el `li` cierra. Así un tag con `&`, `<` o acentos
    // escapados vuelve entero en vez de partido en pedazos.
    let mut li_text = String::new();

    loop {
        match reader.read_event() {
            Ok(Event::Start(e)) => match local_name(e.name()).as_str() {
                "Description" => {
                    if rating.is_none() {
                        rating = rating_from_attrs(&e);
                    }
                }
                "subject" => in_subject = true,
                "hierarchicalSubject" => in_hierarchical = true,
                "Rating" => in_rating_elem = true,
                "li" => {
                    in_li = true;
                    li_text.clear();
                }
                _ => {}
            },
            Ok(Event::Empty(e)) => {
                // Un `rdf:Description` autocontenido puede llevar el puntaje como
                // atributo y no tener hijos.
                if local_name(e.name()) == "Description" && rating.is_none() {
                    rating = rating_from_attrs(&e);
                }
            }
            Ok(Event::Text(e)) => {
                let text = decode_text(&e);
                if in_rating_elem {
                    if let Some(parsed) = parse_rating(&text) {
                        rating = Some(parsed);
                    }
                } else if in_li {
                    li_text.push_str(&text);
                }
            }
            // Una entidad dentro de un tag (`&amp;`, `&#233;`): se resuelve y se
            // suma al texto del `li`. Dentro del puntaje no se esperan entidades
            // (es numérico), así que ahí se ignoran.
            Ok(Event::GeneralRef(reference)) => {
                if in_li {
                    if let Some(ch) = resolve_entity(&reference) {
                        li_text.push(ch);
                    }
                }
            }
            // Un tag puede venir en una sección CDATA (`<![CDATA[Playa & mar]]>`):
            // su contenido es literal (no se desescapa) y se suma al texto del
            // `li`. Sin esto se perdía el tag entero.
            Ok(Event::CData(e)) => {
                if in_li {
                    li_text.push_str(&e);
                }
            }
            Ok(Event::End(e)) => match local_name(e.name()).as_str() {
                "subject" => in_subject = false,
                "hierarchicalSubject" => in_hierarchical = false,
                "Rating" => in_rating_elem = false,
                "li" => {
                    in_li = false;
                    let value = li_text.trim();
                    if !value.is_empty() {
                        if in_subject {
                            tags.push(value.to_string());
                        } else if in_hierarchical {
                            hierarchical.push(value.to_string());
                        }
                    }
                    li_text.clear();
                }
                _ => {}
            },
            Ok(Event::Eof) => break,
            // Comentarios, PIs, declaración y demás: se ignoran.
            Ok(_) => {}
            // Ante un XML mal formado se devuelve lo rescatado hasta acá.
            Err(_) => break,
        }
    }

    if tags.is_empty() {
        tags = hierarchical;
    }

    XmpMetadata { rating, tags }
}

/// La ruta del sidecar de una imagen: su ruta completa con `.xmp` agregado
/// (`/x/IMG.jpg` → `/x/IMG.jpg.xmp`). Es la convención que digiKam lee por
/// omisión; conserva la extensión original para no confundir dos archivos que se
/// llaman igual con distinta extensión.
pub fn sidecar_path(image_path: &Path) -> PathBuf {
    let mut raw = image_path.as_os_str().to_os_string();
    raw.push(".xmp");
    PathBuf::from(raw)
}

/// Lee el sidecar distinguiendo «no hay sidecar» de «hay pero no se pudo leer».
/// Devuelve `Ok(None)` **sólo** cuando el archivo no existe; ante cualquier otro
/// error de lectura devuelve `Err`. Esa distinción importa para quien va a
/// reescribir el sidecar (`set_rating`/`set_tags`): sin ella, un sidecar
/// ilegible se tomaría como vacío y se lo pisaría, borrando lo que tenía.
pub fn read_sidecar_result(image_path: &Path) -> io::Result<Option<XmpMetadata>> {
    match std::fs::read_to_string(sidecar_path(image_path)) {
        Ok(xml) => Ok(Some(parse_xmp(&xml))),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

/// Lee el sidecar de una imagen si se puede. Devuelve `None` si no hay sidecar
/// o no se puede leer; un XMP ilegible se parsea tolerante (puede volver vacío).
/// Para el (re)indexado, donde un error de lectura sólo significa «sin
/// metadata», no distinguir no borra nada. Quien reescribe el sidecar usa
/// [`read_sidecar_result`], que sí distingue.
pub fn read_sidecar(image_path: &Path) -> Option<XmpMetadata> {
    read_sidecar_result(image_path).ok().flatten()
}

/// Escribe el sidecar de una imagen de forma atómica: primero a un temporal en
/// el **mismo** directorio (para que el `rename` sea atómico, sin cruzar
/// sistemas de archivos) y después lo renombra sobre el destino. Así nunca queda
/// un `.xmp` a medio escribir: o está el viejo entero o el nuevo entero.
pub fn write_sidecar(image_path: &Path, meta: &XmpMetadata) -> io::Result<()> {
    let dest = sidecar_path(image_path);
    let dir = dest.parent().ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            "el sidecar no tiene directorio padre",
        )
    })?;

    let xml = build_xmp(meta);

    // Nombre temporal único por proceso e instante, para que dos escrituras en
    // paralelo sobre el mismo directorio no se pisen el temporal.
    let pid = std::process::id();
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let tmp = dir.join(format!(".vasak-gallery-{pid}-{nanos}.xmp.tmp"));

    // Cualquier fallo después de crear el temporal (crear, escribir o `sync`)
    // lo borra antes de salir: si no, un disco lleno iría dejando un
    // `.vasak-gallery-*.xmp.tmp` por cada intento fallido junto a la foto.
    let written = (|| -> io::Result<()> {
        let mut file = std::fs::File::create(&tmp)?;
        file.write_all(xml.as_bytes())?;
        file.sync_all()?;
        Ok(())
    })();
    if let Err(e) = written {
        let _ = std::fs::remove_file(&tmp);
        return Err(e);
    }

    match std::fs::rename(&tmp, &dest) {
        Ok(()) => Ok(()),
        Err(e) => {
            // Si el rename falla, no dejar el temporal tirado.
            let _ = std::fs::remove_file(&tmp);
            Err(e)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const DIGIKAM: &str = include_str!("../../tests/fixtures/digikam.jpg.xmp");

    fn tags(v: &[&str]) -> Vec<String> {
        v.iter().map(|t| t.to_string()).collect()
    }

    fn meta(rating: Option<u8>, t: &[&str]) -> XmpMetadata {
        XmpMetadata {
            rating,
            tags: tags(t),
        }
    }

    /// Directorio temporal único que se borra al salir del alcance, pase lo
    /// que pase en la prueba.
    struct Temporal(PathBuf);

    impl Temporal {
        fn nuevo(nombre: &str) -> Self {
            let nanos = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos();
            let dir = std::env::temp_dir().join(format!(
                "vasak-gallery-xmp-{nombre}-{}-{nanos}",
                std::process::id()
            ));
            std::fs::create_dir_all(&dir).unwrap();
            Temporal(dir)
        }

        fn imagen(&self, nombre: &str) -> PathBuf {
            self.0.join(nombre)
        }
    }

    impl Drop for Temporal {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    // ── sidecar_path ──────────────────────────────────────────────────────────

    #[test]
    fn el_sidecar_conserva_la_extension_de_la_imagen() {
        assert_eq!(
            sidecar_path(Path::new("/x/IMG.jpg")),
            PathBuf::from("/x/IMG.jpg.xmp")
        );
    }

    #[test]
    fn el_sidecar_con_varios_puntos_agrega_solo_al_final() {
        assert_eq!(
            sidecar_path(Path::new("/x/mi.foto.v2.png")),
            PathBuf::from("/x/mi.foto.v2.png.xmp")
        );
    }

    #[test]
    fn el_sidecar_de_un_archivo_sin_extension_agrega_xmp() {
        assert_eq!(
            sidecar_path(Path::new("/x/IMG")),
            PathBuf::from("/x/IMG.xmp")
        );
    }

    #[test]
    fn dos_imagenes_con_el_mismo_nombre_y_otra_extension_no_comparten_sidecar() {
        assert_ne!(
            sidecar_path(Path::new("/x/a.jpg")),
            sidecar_path(Path::new("/x/a.png"))
        );
    }

    // ── normalize_tags ────────────────────────────────────────────────────────

    #[test]
    fn normalizar_recorta_descarta_vacios_y_quita_repetidos_en_orden() {
        let r = normalize_tags(tags(&[" b ", "", "a", "   ", "b", "a ", "c"]));
        assert_eq!(r, tags(&["b", "a", "c"]));
    }

    #[test]
    fn normalizar_distingue_mayusculas_y_conserva_acentos() {
        let r = normalize_tags(tags(&["Playa", "playa", "Cumpleaños"]));
        assert_eq!(r, tags(&["Playa", "playa", "Cumpleaños"]));
    }

    #[test]
    fn normalizar_una_lista_vacia_da_vacia() {
        assert!(normalize_tags(Vec::new()).is_empty());
    }

    // ── build_xmp: el formato que otras aplicaciones esperan ──────────────────

    #[test]
    fn el_xmp_trae_los_namespaces_el_puntaje_y_un_li_por_tag() {
        let xml = build_xmp(&meta(Some(4), &["Playa", "Familia"]));

        assert!(xml.contains("xmlns:rdf=\"http://www.w3.org/1999/02/22-rdf-syntax-ns#\""));
        assert!(xml.contains("xmlns:xmp=\"http://ns.adobe.com/xap/1.0/\""));
        assert!(xml.contains("xmlns:dc=\"http://purl.org/dc/elements/1.1/\""));
        assert!(xml.contains("xmlns:lr=\"http://ns.adobe.com/lightroom/1.0/\""));
        assert!(xml.contains("<xmp:Rating>4</xmp:Rating>"));
        assert!(xml.contains("<dc:subject>"));
        assert!(xml.contains("<lr:hierarchicalSubject>"));
        // Cada tag aparece una vez en cada bolsa: dc:subject y hierarchicalSubject.
        assert_eq!(xml.matches("<rdf:Bag>").count(), 2);
        assert_eq!(xml.matches("<rdf:li>Playa</rdf:li>").count(), 2);
        assert_eq!(xml.matches("<rdf:li>Familia</rdf:li>").count(), 2);
    }

    #[test]
    fn el_xmp_sin_puntaje_no_escribe_rating() {
        let xml = build_xmp(&meta(None, &["Playa"]));
        assert!(!xml.contains("Rating"));
    }

    #[test]
    fn el_xmp_sin_tags_no_escribe_bolsas() {
        let xml = build_xmp(&meta(Some(2), &[]));
        assert!(xml.contains("<xmp:Rating>2</xmp:Rating>"));
        assert!(!xml.contains("rdf:Bag"));
        assert!(!xml.contains("dc:subject"));
    }

    #[test]
    fn el_xmp_escapa_los_caracteres_especiales_de_los_tags() {
        let xml = build_xmp(&meta(None, &["a&b", "<c>", "\"d\""]));
        assert!(xml.contains("<rdf:li>a&amp;b</rdf:li>"));
        assert!(xml.contains("<rdf:li>&lt;c&gt;</rdf:li>"));
        // Nunca queda un `<c>` suelto que rompa el documento.
        assert!(!xml.contains("<c>"));
        assert!(!xml.contains("<rdf:li>a&b</rdf:li>"));
    }

    #[test]
    fn el_xmp_es_xml_bien_formado() {
        let xml = build_xmp(&meta(Some(5), &["a&b", "<c>", "Cumpleaños"]));
        let mut reader = Reader::from_str(&xml);
        loop {
            match reader.read_event() {
                Ok(Event::Eof) => break,
                Ok(_) => {}
                Err(e) => panic!("el XMP armado no es XML válido: {e}"),
            }
        }
    }

    #[test]
    fn un_puntaje_mayor_a_cinco_se_recorta_al_escribir() {
        let xml = build_xmp(&meta(Some(9), &[]));
        assert!(xml.contains("<xmp:Rating>5</xmp:Rating>"));
    }

    // ── build_xmp ↔ parse_xmp en memoria ──────────────────────────────────────

    #[test]
    fn armar_y_leer_devuelve_lo_mismo() {
        let casos = [
            meta(Some(4), &["Playa", "Familia"]),
            meta(Some(0), &[]),
            meta(Some(0), &["x"]),
            meta(Some(5), &[]),
            meta(Some(1), &["uno"]),
            meta(None, &["solo", "tags"]),
            meta(None, &[]),
            meta(Some(3), &["Cumpleaños", "niño", "日本"]),
        ];
        for caso in casos {
            assert_eq!(parse_xmp(&build_xmp(&caso)), caso, "caso {caso:?}");
        }
    }

    #[test]
    fn los_tags_con_caracteres_especiales_hacen_ida_y_vuelta_en_memoria() {
        // `&`, `<`, `>`, comillas y apóstrofo: el escritor los escapa y el
        // lector tiene que devolver cada tag entero, no partido en pedazos.
        let caso = meta(
            Some(2),
            &["a&b", "<c>", "d>e", "con \"comillas\"", "l'apóstrofo"],
        );
        assert_eq!(parse_xmp(&build_xmp(&caso)), caso);
    }

    #[test]
    fn un_puntaje_cero_explicito_se_distingue_de_sin_puntaje() {
        assert_eq!(parse_xmp(&build_xmp(&meta(Some(0), &[]))).rating, Some(0));
        assert_eq!(parse_xmp(&build_xmp(&meta(None, &[]))).rating, None);
    }

    // ── parse_xmp tolerante ───────────────────────────────────────────────────

    #[test]
    fn lee_un_xmp_tal_como_lo_escribe_digikam() {
        // Puntaje como atributo de rdf:Description, y dc:subject presente.
        let m = parse_xmp(DIGIKAM);
        assert_eq!(m.rating, Some(3));
        // Con dc:subject, las jerarquías de lr no se mezclan.
        assert_eq!(m.tags, tags(&["Playa", "Cumpleaños"]));
    }

    #[test]
    fn el_puntaje_puede_venir_como_elemento_hijo() {
        let xml = r#"<x:xmpmeta xmlns:x="adobe:ns:meta/"><rdf:RDF xmlns:rdf="r">
            <rdf:Description xmlns:xmp="x"><xmp:Rating>2</xmp:Rating></rdf:Description>
            </rdf:RDF></x:xmpmeta>"#;
        assert_eq!(parse_xmp(xml).rating, Some(2));
    }

    #[test]
    fn el_puntaje_puede_venir_como_atributo_de_un_description_autocontenido() {
        let xml =
            r#"<rdf:RDF xmlns:rdf="r"><rdf:Description xmlns:xmp="x" xmp:Rating="5"/></rdf:RDF>"#;
        assert_eq!(parse_xmp(xml).rating, Some(5));
    }

    #[test]
    fn un_puntaje_fuera_de_rango_o_no_numerico_se_descarta() {
        for malo in ["6", "-1", "99", "cuatro", "", "3.5"] {
            let attr = format!(
                r#"<rdf:RDF xmlns:rdf="r"><rdf:Description xmlns:xmp="x" xmp:Rating="{malo}"/></rdf:RDF>"#
            );
            assert_eq!(parse_xmp(&attr).rating, None, "atributo {malo:?}");
            let elem = format!(
                r#"<rdf:RDF xmlns:rdf="r"><rdf:Description xmlns:xmp="x"><xmp:Rating>{malo}</xmp:Rating></rdf:Description></rdf:RDF>"#
            );
            assert_eq!(parse_xmp(&elem).rating, None, "elemento {malo:?}");
        }
    }

    #[test]
    fn los_bordes_del_puntaje_valido_se_aceptan() {
        for (texto, esperado) in [("0", 0u8), ("5", 5u8), (" 4 ", 4u8)] {
            let xml = format!(
                r#"<rdf:RDF xmlns:rdf="r"><rdf:Description xmlns:xmp="x" xmp:Rating="{texto}"/></rdf:RDF>"#
            );
            assert_eq!(parse_xmp(&xml).rating, Some(esperado));
        }
    }

    #[test]
    fn sin_dc_subject_los_tags_salen_de_hierarchical_subject() {
        let xml = r#"<rdf:RDF xmlns:rdf="r"><rdf:Description xmlns:lr="l">
            <lr:hierarchicalSubject><rdf:Bag>
              <rdf:li>Lugares|Playa</rdf:li><rdf:li>Gente</rdf:li>
            </rdf:Bag></lr:hierarchicalSubject>
            </rdf:Description></rdf:RDF>"#;
        assert_eq!(parse_xmp(xml).tags, tags(&["Lugares|Playa", "Gente"]));
    }

    #[test]
    fn un_documento_sin_nada_da_metadata_vacia() {
        assert_eq!(parse_xmp(""), XmpMetadata::default());
        assert_eq!(parse_xmp("no es xml"), XmpMetadata::default());
        let vacio = r#"<rdf:RDF xmlns:rdf="r"><rdf:Description/></rdf:RDF>"#;
        assert_eq!(parse_xmp(vacio), XmpMetadata::default());
    }

    #[test]
    fn un_xml_mal_formado_no_entra_en_panico_y_devuelve_lo_rescatado() {
        // Se corta a mitad: el puntaje y el primer tag ya se leyeron.
        let cortado = r#"<rdf:RDF xmlns:rdf="r"><rdf:Description xmlns:xmp="x" xmp:Rating="4">
            <dc:subject><rdf:Bag><rdf:li>Playa</rdf:li><rdf:li>Fam"#;
        let m = parse_xmp(cortado);
        assert_eq!(m.rating, Some(4));
        assert_eq!(m.tags.first().map(String::as_str), Some("Playa"));

        // Etiquetas cruzadas y basura binaria: sólo importa no entrar en pánico.
        let _ = parse_xmp("<a><b></a></b><<<>>>");
        let _ = parse_xmp("\u{0}\u{1}<rdf:li>");
    }

    #[test]
    fn los_li_fuera_de_una_bolsa_de_tags_se_ignoran() {
        let xml = r#"<rdf:RDF xmlns:rdf="r"><rdf:Description>
            <dc:creator><rdf:Seq><rdf:li>Autor</rdf:li></rdf:Seq></dc:creator>
            </rdf:Description></rdf:RDF>"#;
        assert!(parse_xmp(xml).tags.is_empty());
    }

    #[test]
    fn una_entidad_de_dtd_no_se_expande() {
        let xml = r#"<!DOCTYPE x [<!ENTITY secreto "FILTRADO">]>
            <rdf:RDF xmlns:rdf="r"><rdf:Description><dc:subject><rdf:Bag>
            <rdf:li>&secreto;</rdf:li></rdf:Bag></dc:subject></rdf:Description></rdf:RDF>"#;
        assert!(!parse_xmp(xml).tags.iter().any(|t| t.contains("FILTRADO")));
    }

    // ── I/O en disco ──────────────────────────────────────────────────────────

    #[test]
    fn escribir_y_leer_el_sidecar_en_disco_devuelve_lo_mismo() {
        let casos = [
            meta(Some(4), &["Playa", "Familia"]),
            meta(Some(3), &[]),
            meta(None, &["solo", "tags"]),
            meta(None, &[]),
            meta(Some(0), &[]),
            meta(Some(5), &["Cumpleaños", "niño", "canción"]),
        ];
        for (i, caso) in casos.into_iter().enumerate() {
            let dir = Temporal::nuevo("roundtrip");
            let img = dir.imagen(&format!("foto-{i}.jpg"));

            write_sidecar(&img, &caso).unwrap();

            assert_eq!(read_sidecar(&img), Some(caso.clone()), "caso {caso:?}");
        }
    }

    #[test]
    fn los_tags_con_caracteres_especiales_hacen_ida_y_vuelta_en_disco() {
        let dir = Temporal::nuevo("especiales");
        let img = dir.imagen("a.jpg");
        let caso = meta(
            Some(2),
            &["a&b", "<c>", "d>e", "con \"comillas\"", "l'apóstrofo"],
        );

        write_sidecar(&img, &caso).unwrap();

        assert_eq!(read_sidecar(&img), Some(caso));
    }

    #[test]
    fn el_sidecar_se_escribe_junto_a_la_imagen_con_su_nombre_mas_xmp() {
        let dir = Temporal::nuevo("ubicacion");
        let img = dir.imagen("IMG_0001.JPG");

        write_sidecar(&img, &meta(Some(1), &[])).unwrap();

        assert!(dir.imagen("IMG_0001.JPG.xmp").is_file());
        // No toca la imagen ni la crea.
        assert!(!img.exists());
    }

    #[test]
    fn reescribir_el_sidecar_reemplaza_el_contenido_anterior() {
        let dir = Temporal::nuevo("reescribir");
        let img = dir.imagen("a.png");

        write_sidecar(&img, &meta(Some(5), &["viejo", "otro"])).unwrap();
        write_sidecar(&img, &meta(Some(1), &["nuevo"])).unwrap();

        assert_eq!(read_sidecar(&img), Some(meta(Some(1), &["nuevo"])));
    }

    #[test]
    fn la_escritura_no_deja_temporales_en_el_directorio() {
        let dir = Temporal::nuevo("temporales");
        let img = dir.imagen("a.jpg");

        write_sidecar(&img, &meta(Some(2), &["x"])).unwrap();
        write_sidecar(&img, &meta(Some(3), &["y"])).unwrap();

        let nombres: Vec<String> = std::fs::read_dir(&dir.0)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(nombres, vec!["a.jpg.xmp".to_string()]);
    }

    #[test]
    fn sin_sidecar_no_hay_metadata() {
        let dir = Temporal::nuevo("ausente");
        assert_eq!(read_sidecar(&dir.imagen("no-existe.jpg")), None);
    }

    #[test]
    fn un_sidecar_ilegible_se_lee_tolerante_y_no_rompe() {
        let dir = Temporal::nuevo("basura");
        let img = dir.imagen("a.jpg");
        std::fs::write(sidecar_path(&img), "esto no es xmp").unwrap();
        assert_eq!(read_sidecar(&img), Some(XmpMetadata::default()));
    }

    #[test]
    fn se_lee_el_sidecar_que_dejo_digikam_desde_disco() {
        let dir = Temporal::nuevo("digikam");
        let img = dir.imagen("playa.jpg");
        std::fs::write(sidecar_path(&img), DIGIKAM).unwrap();
        assert_eq!(
            read_sidecar(&img),
            Some(meta(Some(3), &["Playa", "Cumpleaños"]))
        );
    }

    #[test]
    fn escribir_en_un_directorio_que_no_existe_da_error_en_vez_de_panico() {
        let dir = Temporal::nuevo("inexistente");
        let img = dir.imagen("no-hay-carpeta/a.jpg");
        assert!(write_sidecar(&img, &meta(Some(1), &[])).is_err());
    }

    // ── read_sidecar_result ───────────────────────────────────────────────────

    #[test]
    fn sin_sidecar_el_resultado_es_ok_none() {
        let dir = Temporal::nuevo("resultado-ausente");
        let r = read_sidecar_result(&dir.imagen("no-existe.jpg"));
        assert!(matches!(r, Ok(None)), "se esperaba Ok(None), vino {r:?}");
    }

    #[test]
    fn un_sidecar_legible_da_ok_some_con_su_contenido() {
        let dir = Temporal::nuevo("resultado-legible");
        let img = dir.imagen("a.jpg");
        write_sidecar(&img, &meta(Some(4), &["playa", "familia"])).unwrap();
        assert_eq!(
            read_sidecar_result(&img).unwrap(),
            Some(meta(Some(4), &["playa", "familia"]))
        );
    }

    #[test]
    fn un_error_de_lectura_que_no_es_not_found_da_err_y_no_none() {
        // Un directorio llamado `<img>.xmp`: leerlo falla, pero no con NotFound.
        // Tomarlo por «sin sidecar» haría que set_rating/set_tags lo pisaran.
        let dir = Temporal::nuevo("resultado-ilegible");
        let img = dir.imagen("a.jpg");
        std::fs::create_dir(sidecar_path(&img)).unwrap();
        let err = read_sidecar_result(&img).expect_err("debía ser Err");
        assert_ne!(err.kind(), io::ErrorKind::NotFound);
    }

    #[test]
    fn read_sidecar_trata_un_error_de_lectura_como_sin_metadata() {
        let dir = Temporal::nuevo("resultado-ilegible-tolerante");
        let img = dir.imagen("a.jpg");
        std::fs::create_dir(sidecar_path(&img)).unwrap();
        assert_eq!(read_sidecar(&img), None);
    }

    // ── normalize_tags: caracteres que XML 1.0 no admite ──────────────────────

    #[test]
    fn normalizar_quita_los_caracteres_de_control_que_xml_no_admite() {
        assert_eq!(normalize_tags(tags(&["a\u{0001}b"])), tags(&["ab"]));
        assert_eq!(normalize_tags(tags(&["x\u{0}y\u{1F}z"])), tags(&["xyz"]));
        assert_eq!(normalize_tags(tags(&["p\u{FFFE}q\u{FFFF}"])), tags(&["pq"]));
    }

    #[test]
    fn normalizar_descarta_el_tag_que_queda_vacio_tras_quitar_los_invalidos() {
        assert_eq!(
            normalize_tags(tags(&["\u{0001}\u{0002}", "ok", " \u{0003} "])),
            tags(&["ok"])
        );
    }

    #[test]
    fn normalizar_deduplica_despues_de_quitar_los_invalidos() {
        assert_eq!(normalize_tags(tags(&["a\u{0001}", "a"])), tags(&["a"]));
    }

    #[test]
    fn normalizar_conserva_acentos_puntuacion_y_emojis_validos() {
        assert_eq!(
            normalize_tags(tags(&["Cumpleaños", "mar & sol, 2026!", "🌴"])),
            tags(&["Cumpleaños", "mar & sol, 2026!", "🌴"])
        );
    }

    #[test]
    fn un_tag_sanitizado_produce_un_xmp_que_se_lee_de_vuelta() {
        let limpio = normalize_tags(tags(&["a\u{0001}b"]));
        let xml = build_xmp(&XmpMetadata {
            rating: None,
            tags: limpio,
        });
        assert_eq!(parse_xmp(&xml).tags, tags(&["ab"]));
    }

    // ── parse_xmp: CDATA dentro de rdf:li ─────────────────────────────────────

    const CDATA_XMP: &str = r#"<x:xmpmeta xmlns:x="adobe:ns:meta/">
<rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#"
         xmlns:dc="http://purl.org/dc/elements/1.1/">
<rdf:Description>
<dc:subject><rdf:Bag>
<rdf:li><![CDATA[Playa & mar]]></rdf:li>
<rdf:li>Familia</rdf:li>
</rdf:Bag></dc:subject>
</rdf:Description></rdf:RDF></x:xmpmeta>"#;

    #[test]
    fn un_tag_en_cdata_se_lee_entero() {
        assert_eq!(parse_xmp(CDATA_XMP).tags, tags(&["Playa & mar", "Familia"]));
    }

    #[test]
    fn el_cdata_es_literal_y_no_se_desescapa() {
        let xml = CDATA_XMP.replace("Playa & mar", "&lt;tal cual&gt;");
        assert_eq!(parse_xmp(&xml).tags[0], "&lt;tal cual&gt;");
    }

    #[test]
    fn el_texto_y_el_cdata_de_un_mismo_li_se_concatenan() {
        let xml = CDATA_XMP.replace("<![CDATA[Playa & mar]]>", "Playa <![CDATA[& ]]>mar");
        assert_eq!(parse_xmp(&xml).tags[0], "Playa & mar");
    }

    #[test]
    fn un_cdata_fuera_de_una_bolsa_de_tags_se_ignora() {
        let xml = CDATA_XMP.replace("<rdf:Description>", "<rdf:Description><![CDATA[suelto]]>");
        assert_eq!(parse_xmp(&xml).tags, tags(&["Playa & mar", "Familia"]));
    }
}
