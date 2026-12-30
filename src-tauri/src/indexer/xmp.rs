//! Metadata XMP en sidecar: puntaje (0–5) y etiquetas por imagen, guardados en
//! un archivo `.xmp` junto a la foto. Es el formato estándar y portable que
//! leen otras aplicaciones (digiKam, Lightroom): así el puntaje y los tags
//! viajan con la foto y no quedan atrapados en el índice de la galería.
//!
//! La lógica pura —armar el documento XMP y volver a leerlo— está separada del
//! I/O de archivos a propósito: `build_xmp` y `parse_xmp` no tocan el disco, se
//! prueban sin sembrar archivos, y el I/O (`read_sidecar`, `write_sidecar`) sólo
//! orquesta leer/escribir y delega el formato en ellas.

use crate::indexer::edits::{CropRect, EditSettings};
use quick_xml::escape::escape;
use quick_xml::events::{BytesRef, BytesStart, Event};
use quick_xml::name::{NamespaceResolver, QName, ResolveResult};
use quick_xml::{NsReader, Writer, XmlVersion};
use serde::{Deserialize, Serialize};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

/// Los namespaces XMP, con sus URIs canónicas. Son los que espera cualquier
/// lector de XMP; cambiarlos rompe la interoperabilidad.
const NS_RDF: &str = "http://www.w3.org/1999/02/22-rdf-syntax-ns#";
const NS_XMP: &str = "http://ns.adobe.com/xap/1.0/";
const NS_DC: &str = "http://purl.org/dc/elements/1.1/";
const NS_LR: &str = "http://ns.adobe.com/lightroom/1.0/";
const NS_EXIF: &str = "http://ns.adobe.com/exif/1.0/";
/// El namespace propio de VasakOS para la edición no destructiva: no es de otra
/// aplicación, así que nadie más lo interpreta. Guarda los parámetros de edición
/// (recorte, rotación, ajustes) en el mismo sidecar, sin tocar las propiedades
/// que sí son interoperables (puntaje, etiquetas, descripción, fecha).
const NS_VSK: &str = "https://vasak-os.github.io/ns/edit/1.0/";

/// El puntaje y las etiquetas de una imagen, tal como viven en el sidecar.
/// `rating` es `None` cuando la imagen no tiene puntaje asignado; `Some(0)` es
/// un puntaje explícito de cero estrellas, distinto de «sin puntaje».
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct XmpMetadata {
    pub rating: Option<u8>,
    pub tags: Vec<String>,
    /// La fecha de captura en formato XMP (ISO 8601, posiblemente truncado:
    /// `YYYY`, `YYYY-MM` o `YYYY-MM-DDTHH:MM:SS`), tal como viaja en el sidecar.
    /// `None` cuando no hay fecha en el documento. Se lee de `exif:DateTimeOriginal`
    /// —preferido— o, si no está, de `xmp:CreateDate`, y se escribe en los dos.
    /// La galería no la usa para su índice (la fecha efectiva vive en la base,
    /// corregible aparte): es un dato portable para otras aplicaciones.
    pub capture_date: Option<String>,
    /// La descripción o nota libre de la imagen, tal como la escribe quien usa
    /// la galería. Se guarda en `dc:description` como un *language alternative*
    /// (`rdf:Alt` con un `rdf:li xml:lang="x-default"`): es la forma estándar que
    /// leen y escriben Lightroom, digiKam y exiftool como «caption/description»,
    /// así la nota viaja con la foto. `None` cuando no hay descripción; una nota
    /// en blanco se normaliza a `None` (se limpia el campo, no se guarda vacío).
    pub description: Option<String>,
    /// Los parámetros de edición no destructiva (recorte, rotación, enderezado,
    /// ajustes de color), guardados en un elemento propio `vsk:Develop`. `None`
    /// cuando la imagen no tiene ediciones (o cuando las que tenía equivalen a no
    /// editar): el original se muestra tal cual. No es interoperable con otras
    /// aplicaciones; es específico de VasakOS.
    pub develop: Option<EditSettings>,
    /// La identidad del archivo al que pertenece este sidecar (`vsk:FileId`): el
    /// par (mtime, tamaño) del original, el mismo que el escaneo usa como firma. Se
    /// estampa en cada escritura y se comprueba al aplicar el sidecar: si otra foto
    /// ocupa después la misma ruta, su identidad no coincide y el puntaje, las
    /// etiquetas y las ediciones de la foto anterior no se le heredan. `None` en un
    /// sidecar viejo que todavía no la tiene; eso se trata como que pertenece
    /// (compatibilidad hacia atrás) y se rellena en la próxima escritura.
    pub identity: Option<FileIdentity>,
}

/// La identidad del archivo de una foto: su fecha de modificación (en nanosegundos
/// con signo desde el epoch) y su tamaño. Es el mismo par barato que el escaneo usa
/// como firma para detectar una edición in situ —un solo `stat`, sin leer el
/// contenido—. Se guarda en el sidecar (`vsk:FileId`) para saber a qué archivo
/// pertenece: distingue «la misma foto, restaurada de la papelera» (identidad
/// igual: conserva sus ediciones) de «otra foto que ocupó la misma ruta» (identidad
/// distinta: no hereda nada). No sobrevive a una copia —copiar cambia el mtime—,
/// que es el lado conservador: ante la duda, no se heredan ediciones.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileIdentity {
    pub mtime: i64,
    pub size: i64,
}

impl FileIdentity {
    /// Calcula la identidad del archivo en `path` con un solo `stat`. `None` si no
    /// se pueden leer sus metadatos (ausente o inaccesible). Comparte la lógica del
    /// mtime con la firma del escaneo ([`crate::indexer::scanner`]): mtime con signo
    /// relativo al epoch, para que dos marcas pre-epoch distintas no se confundan.
    pub fn of(path: &Path) -> Option<Self> {
        let meta = std::fs::metadata(path).ok()?;
        let size = meta.len() as i64;
        let modified = meta.modified().ok()?;
        let mtime = match modified.duration_since(std::time::UNIX_EPOCH) {
            Ok(d) => i64::try_from(d.as_nanos()).unwrap_or(i64::MAX),
            Err(e) => i64::try_from(e.duration().as_nanos())
                .map(|n| -n)
                .unwrap_or(i64::MIN),
        };
        Some(Self { mtime, size })
    }
}

/// **No se soporta editar el archivo original POR FUERA de la galería.** La pertenencia del
/// sidecar se decide comparando su `vsk:FileId` con la identidad `(mtime, tamaño)` del archivo
/// que está AHORA en la ruta (#112). Una edición externa del original cambia esa identidad, así
/// que el `.xmp` propio (estampado con la identidad vieja) pasa a tratarse como ajeno: sus
/// ediciones de la galería no se aplican, y un guardado posterior puede sobreescribirlo. Es por
/// diseño —la superficie chica que arregla #112 sin heredar sidecars de rutas reusadas—, no un
/// bug. La edición no destructiva de la galería (#111) NO toca el archivo original, así que no
/// cambia su identidad y su sidecar siempre se reconoce como propio.
///
/// ¿El sidecar con identidad `recorded` pertenece al archivo cuya identidad actual
/// es `current`? Un sidecar sin identidad (`recorded` None) se trata como que sí,
/// por compatibilidad hacia atrás: los sidecars viejos no la tienen y no se
/// invalidan sus ediciones. Si no se pudo leer la identidad actual (`current` None,
/// un `stat` que falló) también se conserva: no se invalida por un error
/// transitorio. Sólo una identidad presente que difiere de la actual marca el
/// sidecar como ajeno —la foto de esa ruta cambió por otra distinta—.
pub fn sidecar_belongs(recorded: Option<FileIdentity>, current: Option<FileIdentity>) -> bool {
    match (recorded, current) {
        (Some(r), Some(c)) => r == c,
        _ => true,
    }
}

/// El resultado de leer un sidecar comprobando que pertenezca al archivo que está
/// ahora en su ruta.
#[derive(Debug, Clone, PartialEq)]
pub enum SidecarRead {
    /// No hay sidecar junto a la foto.
    Absent,
    /// Hay sidecar y pertenece a la foto (su identidad coincide, o es un sidecar
    /// viejo sin identidad): su metadata se aplica.
    Owned(XmpMetadata),
    /// Hay sidecar pero su identidad no coincide con la de la foto actual: pertenece
    /// a otra foto que ocupó antes esta ruta. No se aplica (no se hereda nada) y
    /// conviene limpiarlo.
    Foreign(XmpMetadata),
}

/// Lee el sidecar de `image_path` y comprueba que pertenezca al archivo que está
/// ahora en esa ruta, comparando su identidad guardada contra `current` (la
/// identidad actual del archivo, que el que llama ya calculó, para no repetir el
/// `stat`). Distingue «no hay sidecar» ([`SidecarRead::Absent`]) de un error de
/// lectura (`Err`), igual que [`read_sidecar_result`].
pub fn read_sidecar_owned(
    image_path: &Path,
    current: Option<FileIdentity>,
) -> io::Result<SidecarRead> {
    match read_sidecar_result(image_path)? {
        None => Ok(SidecarRead::Absent),
        Some(meta) => {
            if sidecar_belongs(meta.identity, current) {
                Ok(SidecarRead::Owned(meta))
            } else {
                Ok(SidecarRead::Foreign(meta))
            }
        }
    }
}

/// Como [`read_sidecar_owned`], pero calculando la identidad actual del archivo acá
/// mismo (un `stat`). Para los lectores de a una foto (visor, exportación) que no la
/// traen precalculada; el escaneo usa [`read_sidecar_owned`] con la firma que ya
/// tiene.
pub fn read_sidecar_owned_now(image_path: &Path) -> io::Result<SidecarRead> {
    read_sidecar_owned(image_path, FileIdentity::of(image_path))
}

/// Las propiedades XMP que el parser y el editor reconocen, identificadas por
/// la URI de su namespace y su nombre local. Resolver por URI —y no por el
/// prefijo literal— evita confundir, por ejemplo, un `xmp:Rating` de digiKam
/// con un `otro:Rating` de una aplicación ajena que casualmente use el mismo
/// nombre local bajo otra URI.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Prop {
    Rating,
    Subject,
    Hierarchical,
    Li,
    Description,
    /// `dc:description`: la descripción o nota libre de la imagen. Ojo que no es
    /// `rdf:Description` (el contenedor RDF, arriba `Description`): se distinguen
    /// por namespace (`dc` vs `rdf`) y por nombre local (`description` vs
    /// `Description`).
    DcDescription,
    /// `exif:DateTimeOriginal`: la fecha de captura preferida.
    ExifDate,
    /// `xmp:CreateDate`: la otra forma habitual de la fecha de captura.
    CreateDate,
    /// `vsk:Develop`: los parámetros de edición no destructiva de VasakOS.
    Develop,
    /// `vsk:FileId`: la identidad del archivo al que pertenece el sidecar.
    FileId,
    Other,
}

/// ¿El nombre resuelto corresponde a la propiedad `(want_ns, want_local)`?
///
/// Se exige el nombre local y, **si el prefijo está ligado a una URI**, que esa
/// URI sea la canónica: así cualquier prefijo que una aplicación elija para el
/// namespace sigue andando (la tolerancia que importa), pero un namespace
/// distinto con el mismo nombre local ya no se cuela. Cuando el prefijo no está
/// declarado (`Unbound`/`Unknown`) se cae a comparar sólo por nombre local, para
/// no romper sidecars que omiten la declaración.
fn prop_matches(res: &ResolveResult, local: &str, want_ns: &str, want_local: &str) -> bool {
    local == want_local
        && match res {
            ResolveResult::Bound(ns) => ns.as_ref() == want_ns,
            _ => true,
        }
}

/// Clasifica un elemento por su namespace y nombre local resueltos.
fn classify_element(resolver: &NamespaceResolver, name: QName) -> Prop {
    let (res, local) = resolver.resolve_element(name);
    let local = local.as_ref();
    if prop_matches(&res, local, NS_XMP, "Rating") {
        Prop::Rating
    } else if prop_matches(&res, local, NS_DC, "subject") {
        Prop::Subject
    } else if prop_matches(&res, local, NS_LR, "hierarchicalSubject") {
        Prop::Hierarchical
    } else if prop_matches(&res, local, NS_RDF, "li") {
        Prop::Li
    } else if prop_matches(&res, local, NS_RDF, "Description") {
        Prop::Description
    } else if prop_matches(&res, local, NS_DC, "description") {
        Prop::DcDescription
    } else if prop_matches(&res, local, NS_EXIF, "DateTimeOriginal") {
        Prop::ExifDate
    } else if prop_matches(&res, local, NS_XMP, "CreateDate") {
        Prop::CreateDate
    } else if prop_matches(&res, local, NS_VSK, "Develop") {
        Prop::Develop
    } else if prop_matches(&res, local, NS_VSK, "FileId") {
        Prop::FileId
    } else {
        Prop::Other
    }
}

/// Lee los parámetros de edición no destructiva de los atributos de un
/// `vsk:Develop`. El elemento ya se identificó como propio (por URI), así que los
/// atributos se leen por su nombre local sin volver a resolver su namespace. Un
/// valor que no parsea deja su campo en el neutro. Devuelve `None` si, una vez
/// normalizado, el resultado no cambia nada (equivale a no tener ediciones).
/// Fija un borde del recorte si el valor parsea, y marca que el documento traía un
/// recorte. Un valor ilegible deja el borde como estaba y no cuenta como recorte.
fn set_crop_edge(edge: &mut f32, saw_crop: &mut bool, value: &str) {
    if let Ok(v) = value.parse::<f32>() {
        *edge = v;
        *saw_crop = true;
    }
}

fn read_develop_attrs(resolver: &NamespaceResolver, start: &BytesStart) -> Option<EditSettings> {
    let mut settings = EditSettings::default();
    let mut crop = CropRect::FULL;
    let mut saw_crop = false;

    for attr in start.attributes().flatten() {
        let (_res, local) = resolver.resolve_attribute(attr.key);
        let value = match attr.normalized_value(XmlVersion::Implicit1_0) {
            Ok(v) => v.into_owned(),
            Err(_) => attr.value.clone().into_owned(),
        };
        let value = value.trim();
        // Un valor que no parsea deja el campo como está (en su neutro). Los
        // escalares usan `unwrap_or(actual)`; los bordes del recorte van por un
        // ayudante que, además, marca que vimos un recorte. Así cada brazo queda
        // plano (sin `if let` anidado) y la complejidad del parseo baja.
        match local.as_ref() {
            "rotation" => settings.rotation = value.parse().unwrap_or(settings.rotation),
            "straighten" => settings.straighten = value.parse().unwrap_or(settings.straighten),
            "brightness" => settings.brightness = value.parse().unwrap_or(settings.brightness),
            "contrast" => settings.contrast = value.parse().unwrap_or(settings.contrast),
            "saturation" => settings.saturation = value.parse().unwrap_or(settings.saturation),
            "autoExposure" => {
                settings.auto_exposure = value.parse().unwrap_or(settings.auto_exposure)
            }
            "autoColor" => settings.auto_color = value.parse().unwrap_or(settings.auto_color),
            "whiteBalance" => {
                settings.white_balance = value.parse().unwrap_or(settings.white_balance)
            }
            "cropLeft" => set_crop_edge(&mut crop.left, &mut saw_crop, value),
            "cropTop" => set_crop_edge(&mut crop.top, &mut saw_crop, value),
            "cropRight" => set_crop_edge(&mut crop.right, &mut saw_crop, value),
            "cropBottom" => set_crop_edge(&mut crop.bottom, &mut saw_crop, value),
            _ => {}
        }
    }

    if saw_crop {
        settings.crop = Some(crop);
    }
    let normalized = settings.normalize();
    if normalized.is_identity() {
        None
    } else {
        Some(normalized)
    }
}

/// El fragmento `<vsk:Develop .../>` con los parámetros de edición como atributos.
/// Sólo se escriben los que se apartan del neutro, más el recorte si lo hay.
/// `ns_attrs` declara `xmlns:vsk` cuando el elemento se inyecta suelto (el editor
/// que preserva el árbol); en el documento regenerado lo declara el
/// `rdf:Description`, y va vacío.
fn develop_block(ns_attrs: &str, dev: &EditSettings) -> String {
    let dev = dev.normalize();
    let mut attrs = String::new();
    if !ns_attrs.is_empty() {
        attrs.push_str(ns_attrs);
        attrs.push(' ');
    }
    attrs.push_str(&format!("vsk:rotation=\"{}\"", dev.rotation));
    if dev.straighten != 0.0 {
        attrs.push_str(&format!(" vsk:straighten=\"{}\"", dev.straighten));
    }
    if dev.brightness != 1.0 {
        attrs.push_str(&format!(" vsk:brightness=\"{}\"", dev.brightness));
    }
    if dev.contrast != 1.0 {
        attrs.push_str(&format!(" vsk:contrast=\"{}\"", dev.contrast));
    }
    if dev.saturation != 1.0 {
        attrs.push_str(&format!(" vsk:saturation=\"{}\"", dev.saturation));
    }
    if dev.auto_exposure {
        attrs.push_str(" vsk:autoExposure=\"true\"");
    }
    if dev.auto_color {
        attrs.push_str(" vsk:autoColor=\"true\"");
    }
    if dev.white_balance {
        attrs.push_str(" vsk:whiteBalance=\"true\"");
    }
    if let Some(c) = dev.crop {
        attrs.push_str(&format!(
            " vsk:cropLeft=\"{}\" vsk:cropTop=\"{}\" vsk:cropRight=\"{}\" vsk:cropBottom=\"{}\"",
            c.left, c.top, c.right, c.bottom
        ));
    }
    format!("   <vsk:Develop {attrs}/>\n")
}

/// Lee la identidad del archivo de los atributos de un `vsk:FileId`. El elemento ya
/// se identificó como propio (por URI), así que los atributos se leen por su nombre
/// local. Exige las dos partes (`mtime` y `size`) legibles como enteros: un
/// `vsk:FileId` incompleto o con basura devuelve `None`, que se trata como «sin
/// identidad» (compatibilidad hacia atrás), nunca como una identidad falsa que
/// invalidaría el sidecar por error.
fn read_fileid_attrs(resolver: &NamespaceResolver, start: &BytesStart) -> Option<FileIdentity> {
    let mut mtime: Option<i64> = None;
    let mut size: Option<i64> = None;
    for attr in start.attributes().flatten() {
        let (_res, local) = resolver.resolve_attribute(attr.key);
        let value = match attr.normalized_value(XmlVersion::Implicit1_0) {
            Ok(v) => v.into_owned(),
            Err(_) => attr.value.clone().into_owned(),
        };
        let value = value.trim();
        match local.as_ref() {
            "mtime" => mtime = value.parse().ok(),
            "size" => size = value.parse().ok(),
            _ => {}
        }
    }
    match (mtime, size) {
        (Some(mtime), Some(size)) => Some(FileIdentity { mtime, size }),
        _ => None,
    }
}

/// El fragmento `<vsk:FileId .../>` con la identidad del archivo como atributos.
/// `ns_attrs` declara `xmlns:vsk` cuando el elemento se inyecta suelto (el editor
/// que preserva el árbol); en el documento regenerado lo declara el
/// `rdf:Description`, y va vacío.
fn fileid_block(ns_attrs: &str, id: &FileIdentity) -> String {
    let ns = if ns_attrs.is_empty() {
        String::new()
    } else {
        format!("{ns_attrs} ")
    };
    format!(
        "   <vsk:FileId {ns}vsk:mtime=\"{}\" vsk:size=\"{}\"/>\n",
        id.mtime, id.size
    )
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

/// Deja una descripción en forma canónica para el sidecar: saca los caracteres
/// que XML no admite, recorta los espacios de los extremos y, si no queda nada,
/// devuelve `None`. Así una nota en blanco (o sólo espacios) **limpia** el campo
/// en vez de guardar un `dc:description` vacío. Los saltos de línea del interior
/// se conservan: una nota puede tener varias líneas.
pub fn normalize_description(text: Option<&str>) -> Option<String> {
    let text = text?;
    let cleaned: String = text.chars().filter(|c| is_xml_char(*c)).collect();
    let trimmed = cleaned.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_string())
    }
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

/// Como [`bag_block`], pero declara `ns_attrs` en el elemento contenedor. El
/// editor que preserva el árbol lo usa para que la propiedad inyectada lleve sus
/// namespaces canónicos consigo, sin depender de cómo el `Description` destino
/// ligue los prefijos.
fn bag_block_ns(element: &str, ns_attrs: &str, items: &[String]) -> String {
    let mut s = format!("   <{element} {ns_attrs}>\n    <rdf:Bag>\n");
    for item in items {
        s.push_str(&format!("     <rdf:li>{}</rdf:li>\n", escape(item)));
    }
    s.push_str(&format!("    </rdf:Bag>\n   </{element}>\n"));
    s
}

/// El bloque `dc:description` como *language alternative* (`rdf:Alt` con un
/// `rdf:li xml:lang="x-default"`), que es la forma que leen Lightroom y digiKam.
/// El texto se escapa. `ns_attrs` declara los namespaces en el elemento
/// contenedor cuando la propiedad se inyecta suelta (el editor que preserva el
/// árbol); en el documento regenerado los declara el `rdf:Description`, y va
/// vacío.
fn description_block(ns_attrs: &str, text: &str) -> String {
    let open = if ns_attrs.is_empty() {
        "   <dc:description>\n".to_string()
    } else {
        format!("   <dc:description {ns_attrs}>\n")
    };
    format!(
        "{open}    <rdf:Alt>\n     <rdf:li xml:lang=\"x-default\">{}</rdf:li>\n    </rdf:Alt>\n   </dc:description>\n",
        escape(text)
    )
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
    // La fecha va en las dos propiedades que leen las otras aplicaciones:
    // `exif:DateTimeOriginal` (la que mira digiKam) y `xmp:CreateDate`.
    if let Some(date) = &meta.capture_date {
        let date = escape(date);
        body.push_str(&format!(
            "   <exif:DateTimeOriginal>{date}</exif:DateTimeOriginal>\n"
        ));
        body.push_str(&format!("   <xmp:CreateDate>{date}</xmp:CreateDate>\n"));
    }
    if !meta.tags.is_empty() {
        body.push_str(&bag_block("dc:subject", &meta.tags));
        body.push_str(&bag_block("lr:hierarchicalSubject", &meta.tags));
    }
    // La descripción, sólo si quedó algo tras normalizarla: una nota en blanco
    // no deja un `dc:description` vacío.
    if let Some(text) = normalize_description(meta.description.as_deref()) {
        body.push_str(&description_block("", &text));
    }
    // Los parámetros de edición no destructiva, sólo si cambian algo.
    if let Some(dev) = &meta.develop {
        if !dev.is_identity() {
            body.push_str(&develop_block("", dev));
        }
    }
    // La identidad del archivo, si la hay: a qué foto pertenece este sidecar.
    if let Some(id) = &meta.identity {
        body.push_str(&fileid_block("", id));
    }

    format!(
        "<?xpacket begin=\"\u{feff}\" id=\"W5M0MpCehiHzreSzNTczkc9d\"?>\n\
<x:xmpmeta xmlns:x=\"adobe:ns:meta/\">\n\
 <rdf:RDF xmlns:rdf=\"{NS_RDF}\">\n\
  <rdf:Description rdf:about=\"\"\n\
    xmlns:xmp=\"{NS_XMP}\"\n\
    xmlns:dc=\"{NS_DC}\"\n\
    xmlns:exif=\"{NS_EXIF}\"\n\
    xmlns:lr=\"{NS_LR}\"\n\
    xmlns:vsk=\"{NS_VSK}\">\n\
{body}  </rdf:Description>\n\
 </rdf:RDF>\n\
</x:xmpmeta>\n\
<?xpacket end=\"w\"?>\n"
    )
}

/// Busca un puntaje entre los atributos de un elemento (digiKam escribe
/// `xmp:Rating` como atributo de `rdf:Description` en algunas versiones). Se
/// resuelve el namespace del atributo: sólo `xmp:Rating` del namespace XMP
/// cuenta, no un `Rating` de otra aplicación.
fn rating_from_attrs(resolver: &NamespaceResolver, start: &BytesStart) -> Option<u8> {
    for attr in start.attributes().flatten() {
        let (res, local) = resolver.resolve_attribute(attr.key);
        if prop_matches(&res, local.as_ref(), NS_XMP, "Rating") {
            // El valor de un puntaje es numérico: no necesita desescaparse.
            if let Some(rating) = parse_rating(attr.value.as_ref()) {
                return Some(rating);
            }
        }
    }
    None
}

/// Busca la fecha de captura entre los atributos de un `rdf:Description` (algunas
/// aplicaciones la escriben como atributo y no como elemento hijo). Rellena
/// `exif` con `exif:DateTimeOriginal` y `create` con `xmp:CreateDate`, cada uno
/// sólo si todavía está vacío, resolviendo el namespace del atributo. El valor se
/// desescapa con la normalización de atributos de XML 1.0.
fn read_date_attrs(
    resolver: &NamespaceResolver,
    start: &BytesStart,
    exif: &mut Option<String>,
    create: &mut Option<String>,
) {
    for attr in start.attributes().flatten() {
        let (res, local) = resolver.resolve_attribute(attr.key);
        let local = local.as_ref();
        let is_exif = exif.is_none() && prop_matches(&res, local, NS_EXIF, "DateTimeOriginal");
        let is_create = create.is_none() && prop_matches(&res, local, NS_XMP, "CreateDate");
        if !is_exif && !is_create {
            continue;
        }
        let value = match attr.normalized_value(XmlVersion::Implicit1_0) {
            Ok(v) => v.into_owned(),
            Err(_) => attr.value.clone().into_owned(),
        };
        let value = value.trim();
        if value.is_empty() {
            continue;
        }
        if is_exif {
            *exif = Some(value.to_string());
        } else {
            *create = Some(value.to_string());
        }
    }
}

/// ¿El `rdf:li` declara `xml:lang="x-default"`? Es la variante preferida de un
/// *language alternative* (`dc:description`): la que una aplicación muestra por
/// omisión. `xml:lang` es un atributo reservado de prefijo fijo, así que se
/// compara la clave cruda sin resolver namespaces; el valor se compara sin
/// distinguir mayúsculas.
fn li_lang_is_default(start: &BytesStart) -> bool {
    start.attributes().flatten().any(|attr| {
        let key: &str = attr.key.as_ref();
        key == "xml:lang"
            && attr
                .normalized_value(XmlVersion::Implicit1_0)
                .map(|v| v.trim().eq_ignore_ascii_case("x-default"))
                .unwrap_or(false)
    })
}

/// Lee puntaje y tags de un documento XMP. Es tolerante a propósito:
///
/// - el puntaje se toma tanto si `xmp:Rating` viene como atributo de
///   `rdf:Description` como si viene como elemento hijo (las dos formas que usa
///   digiKam según la versión);
/// - los tags salen de `dc:subject`, y si ahí no hay, de `lr:hierarchicalSubject`;
/// - la descripción sale de `dc:description`, preferentemente de la variante
///   `x-default` del `rdf:Alt`, y si el documento la trae como texto plano
///   (sin `rdf:Alt`) también se toma;
/// - lo que no se entiende se ignora en vez de romper.
///
/// No se habilita la expansión de entidades del parser: quick-xml no la hace por
/// omisión y así se mantiene, para no exponerse a un XMP malicioso con entidades.
pub fn parse_xmp(xml: &str) -> XmpMetadata {
    let mut reader = NsReader::from_str(xml);

    let mut rating: Option<u8> = None;
    let mut tags: Vec<String> = Vec::new();
    let mut hierarchical: Vec<String> = Vec::new();
    // La fecha de captura, por separado según su propiedad: se prefiere
    // `exif:DateTimeOriginal` y, si no está, se cae a `xmp:CreateDate`.
    let mut exif_date: Option<String> = None;
    let mut create_date: Option<String> = None;
    // La descripción libre, de `dc:description`. `desc_has_default` recuerda si
    // ya se tomó la variante `x-default` (que gana sobre cualquier otra lengua).
    let mut description: Option<String> = None;
    let mut desc_has_default = false;
    // Los parámetros de edición no destructiva, de `vsk:Develop` (el primero gana).
    let mut develop: Option<EditSettings> = None;
    // La identidad del archivo, de `vsk:FileId` (el primero gana).
    let mut identity: Option<FileIdentity> = None;

    // En qué contenedor de tags y en qué texto estamos parados.
    let mut in_subject = false;
    let mut in_hierarchical = false;
    let mut in_li = false;
    let mut in_rating_elem = false;
    let mut in_exif_date = false;
    let mut in_create_date = false;
    let mut in_dc_description = false;
    // ¿El `rdf:li` actual es el `x-default` de un `dc:description`?
    let mut li_is_default = false;
    // El texto directo de un `dc:description` sin `rdf:Alt` (la forma simple que
    // usan algunas aplicaciones), armado por tramos como el de la fecha.
    let mut desc_direct = String::new();
    // El texto de una fecha que viene como elemento hijo, armado por tramos igual
    // que el de un `rdf:li`.
    let mut date_text = String::new();
    // El texto de un `rdf:li` se arma por tramos: el `Event::Text` y las
    // entidades (`Event::GeneralRef`) llegan por separado y van al mismo buffer,
    // que se vuelca cuando el `li` cierra. Así un tag con `&`, `<` o acentos
    // escapados vuelve entero en vez de partido en pedazos.
    let mut li_text = String::new();

    loop {
        // `NsReader` mantiene el contexto de namespaces en vigor; se lee el
        // evento y después se resuelve el nombre con el resolver actual.
        match reader.read_event() {
            Ok(Event::Start(e)) => match classify_element(reader.resolver(), e.name()) {
                Prop::Description => {
                    if rating.is_none() {
                        rating = rating_from_attrs(reader.resolver(), &e);
                    }
                    read_date_attrs(reader.resolver(), &e, &mut exif_date, &mut create_date);
                }
                Prop::Subject => in_subject = true,
                Prop::Hierarchical => in_hierarchical = true,
                Prop::Rating => in_rating_elem = true,
                Prop::ExifDate => {
                    in_exif_date = true;
                    date_text.clear();
                }
                Prop::CreateDate => {
                    in_create_date = true;
                    date_text.clear();
                }
                Prop::DcDescription => {
                    in_dc_description = true;
                    desc_direct.clear();
                }
                Prop::Li => {
                    in_li = true;
                    li_text.clear();
                    li_is_default = in_dc_description && li_lang_is_default(&e);
                }
                Prop::Develop => {
                    if develop.is_none() {
                        develop = read_develop_attrs(reader.resolver(), &e);
                    }
                }
                Prop::FileId => {
                    if identity.is_none() {
                        identity = read_fileid_attrs(reader.resolver(), &e);
                    }
                }
                Prop::Other => {}
            },
            Ok(Event::Empty(e)) => {
                // Un `rdf:Description` autocontenido puede llevar el puntaje y la
                // fecha como atributos y no tener hijos.
                let kind = classify_element(reader.resolver(), e.name());
                if kind == Prop::Description {
                    if rating.is_none() {
                        rating = rating_from_attrs(reader.resolver(), &e);
                    }
                    read_date_attrs(reader.resolver(), &e, &mut exif_date, &mut create_date);
                } else if kind == Prop::Develop && develop.is_none() {
                    // La edición se escribe como elemento vacío (`<vsk:Develop .../>`).
                    develop = read_develop_attrs(reader.resolver(), &e);
                } else if kind == Prop::FileId && identity.is_none() {
                    // La identidad se escribe como elemento vacío (`<vsk:FileId .../>`).
                    identity = read_fileid_attrs(reader.resolver(), &e);
                }
            }
            Ok(Event::Text(e)) => {
                let text = decode_text(&e);
                if in_rating_elem {
                    if let Some(parsed) = parse_rating(&text) {
                        rating = Some(parsed);
                    }
                } else if in_exif_date || in_create_date {
                    date_text.push_str(&text);
                } else if in_li {
                    li_text.push_str(&text);
                } else if in_dc_description {
                    desc_direct.push_str(&text);
                }
            }
            // Una entidad dentro de un tag o de la fecha (`&amp;`, `&#233;`): se
            // resuelve y se suma al mismo buffer que su `Event::Text`. Dentro del
            // puntaje no se esperan entidades (es numérico), así que ahí se ignoran.
            Ok(Event::GeneralRef(reference)) => {
                if let Some(ch) = resolve_entity(&reference) {
                    if in_exif_date || in_create_date {
                        date_text.push(ch);
                    } else if in_li {
                        li_text.push(ch);
                    } else if in_dc_description {
                        desc_direct.push(ch);
                    }
                }
            }
            // El texto puede venir en una sección CDATA (`<![CDATA[Playa & mar]]>`):
            // su contenido es literal (no se desescapa) y se suma al buffer que
            // corresponda. Sin esto se perdía el valor entero.
            Ok(Event::CData(e)) => {
                if in_exif_date || in_create_date {
                    date_text.push_str(&e);
                } else if in_li {
                    li_text.push_str(&e);
                } else if in_dc_description {
                    desc_direct.push_str(&e);
                }
            }
            Ok(Event::End(e)) => match classify_element(reader.resolver(), e.name()) {
                Prop::Subject => in_subject = false,
                Prop::Hierarchical => in_hierarchical = false,
                Prop::Rating => in_rating_elem = false,
                Prop::ExifDate => {
                    in_exif_date = false;
                    let value = date_text.trim();
                    if exif_date.is_none() && !value.is_empty() {
                        exif_date = Some(value.to_string());
                    }
                    date_text.clear();
                }
                Prop::CreateDate => {
                    in_create_date = false;
                    let value = date_text.trim();
                    if create_date.is_none() && !value.is_empty() {
                        create_date = Some(value.to_string());
                    }
                    date_text.clear();
                }
                Prop::DcDescription => {
                    in_dc_description = false;
                    // Forma simple (`<dc:description>texto</dc:description>` sin
                    // `rdf:Alt`): si el `rdf:Alt` no dejó nada, se toma el texto
                    // directo.
                    if description.is_none() {
                        let value = desc_direct.trim();
                        if !value.is_empty() {
                            description = Some(value.to_string());
                        }
                    }
                    desc_direct.clear();
                }
                Prop::Li => {
                    in_li = false;
                    let value = li_text.trim();
                    if !value.is_empty() {
                        if in_subject {
                            tags.push(value.to_string());
                        } else if in_hierarchical {
                            hierarchical.push(value.to_string());
                        } else if in_dc_description {
                            // La variante `x-default` gana sobre cualquier otra;
                            // si no hay `x-default`, se toma la primera no vacía.
                            if li_is_default {
                                description = Some(value.to_string());
                                desc_has_default = true;
                            } else if !desc_has_default && description.is_none() {
                                description = Some(value.to_string());
                            }
                        }
                    }
                    li_text.clear();
                    li_is_default = false;
                }
                Prop::Description | Prop::Develop | Prop::FileId | Prop::Other => {}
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

    XmpMetadata {
        rating,
        tags,
        capture_date: exif_date.or(create_date),
        description,
        develop,
        identity,
    }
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

/// Lee el sidecar como texto crudo, sin parsearlo, distinguiendo «no hay
/// sidecar» (`Ok(None)`) de un error de lectura (`Err`). El editor que preserva
/// el resto del árbol XMP ([`update_xmp`]) trabaja sobre este texto: necesita el
/// documento entero, no sólo el puntaje y los tags que `parse_xmp` extrae.
pub fn read_sidecar_raw(image_path: &Path) -> io::Result<Option<String>> {
    match std::fs::read_to_string(sidecar_path(image_path)) {
        Ok(xml) => Ok(Some(xml)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

/// Escribe el sidecar de una imagen de forma atómica: primero a un temporal en
/// el **mismo** directorio (para que el `rename` sea atómico, sin cruzar
/// sistemas de archivos) y después lo renombra sobre el destino. Así nunca queda
/// un `.xmp` a medio escribir: o está el viejo entero o el nuevo entero.
pub fn write_sidecar(image_path: &Path, meta: &XmpMetadata) -> io::Result<()> {
    write_sidecar_atomic(image_path, &build_xmp(meta))
}

/// Escribe un documento XMP ya armado en el sidecar de la imagen, de forma
/// atómica (temporal en el mismo directorio + `rename`). Separada de
/// [`write_sidecar`] porque el editor que preserva el árbol ([`update_xmp`])
/// produce el XML entero, no un [`XmpMetadata`].
pub fn write_sidecar_atomic(image_path: &Path, xml: &str) -> io::Result<()> {
    let dest = sidecar_path(image_path);
    let dir = dest.parent().ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            "el sidecar no tiene directorio padre",
        )
    })?;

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

/// La edición que se le pide al sidecar: fijar el puntaje, las etiquetas, la
/// fecha de captura **o** la descripción. Siempre una sola a la vez, porque los
/// otros campos se conservan tal cual vengan en el documento, sin reinterpretarlos.
/// `Rating(None)` quita el puntaje; `Tags` con una lista vacía quita las
/// etiquetas; `CaptureDate(None)` quita la fecha; `Description(None)` —o una nota
/// que se normaliza a vacío— quita la descripción. El valor de `CaptureDate` es la
/// fecha ya formateada para XMP (ISO 8601, posiblemente truncada: `YYYY`,
/// `YYYY-MM` o `YYYY-MM-DDTHH:MM:SS`).
#[derive(Debug, Clone, PartialEq)]
pub enum SidecarEdit {
    Rating(Option<u8>),
    Tags(Vec<String>),
    CaptureDate(Option<String>),
    Description(Option<String>),
    /// Fija (o quita, con `None` o con unos parámetros que equivalen a no editar)
    /// los parámetros de edición no destructiva en `vsk:Develop`.
    Develop(Option<EditSettings>),
}

/// Aplica una edición al documento XMP **preservando el resto del árbol**: toca
/// sólo `xmp:Rating` (si edita el puntaje) o `dc:subject` y
/// `lr:hierarchicalSubject` (si edita las etiquetas), y deja intacto todo lo
/// demás —regiones de caras, descripciones, jerarquías de digiKam/Lightroom y
/// cualquier otra propiedad que la galería no conoce—.
///
/// Si el documento no se puede recorrer (está mal formado) o no tiene un
/// `rdf:Description` donde insertar, se cae a regenerar desde cero con
/// [`build_xmp`] a partir de lo que [`parse_xmp`] alcance a rescatar: en ese caso
/// no hay un árbol que preservar. Un `existing` vacío produce un sidecar nuevo.
pub fn update_xmp(existing: &str, edit: &SidecarEdit) -> String {
    rewrite_preserving(existing, Some(edit), None)
        .unwrap_or_else(|| regenerate(existing, Some(edit), None))
}

/// Como [`update_xmp`], pero **estampa la identidad del archivo** (`vsk:FileId`) con
/// `identity`: cada escritura del sidecar deja registrado a qué archivo pertenece,
/// reemplazando cualquier identidad vieja que tuviera. Así un sidecar editado queda
/// atado al archivo que está ahora en la ruta, y una foto distinta que la ocupe
/// después no hereda sus datos. Lo usa el camino de escritura real
/// ([`crate::indexer::commands`]); [`update_xmp`] (sin identidad) queda para los
/// contextos sin un archivo detrás.
pub fn update_xmp_stamped(existing: &str, edit: &SidecarEdit, identity: FileIdentity) -> String {
    rewrite_preserving(existing, Some(edit), Some(identity))
        .unwrap_or_else(|| regenerate(existing, Some(edit), Some(identity)))
}

/// Regenera el sidecar desde cero, aplicando la edición sobre lo que `parse_xmp`
/// rescate del documento. Es el camino de reserva de [`update_xmp`]. Si `identity`
/// es `Some`, la estampa (reemplazando la que hubiera); si es `None`, conserva la
/// que `parse_xmp` rescató.
fn regenerate(
    existing: &str,
    edit: Option<&SidecarEdit>,
    identity: Option<FileIdentity>,
) -> String {
    let mut meta = parse_xmp(existing);
    if let Some(edit) = edit {
        match edit {
            SidecarEdit::Rating(rating) => meta.rating = *rating,
            SidecarEdit::Tags(tags) => meta.tags = tags.clone(),
            SidecarEdit::CaptureDate(date) => meta.capture_date = date.clone(),
            SidecarEdit::Description(text) => meta.description = text.clone(),
            SidecarEdit::Develop(settings) => {
                meta.develop = settings.as_ref().copied().filter(|s| !s.is_identity());
            }
        }
    }
    if let Some(id) = identity {
        meta.identity = Some(id);
    }
    build_xmp(&meta)
}

/// Reescribe el documento conservando cada evento tal cual, salvo la propiedad
/// que se edita: se descarta el subárbol viejo de esa propiedad y se inyecta el
/// nuevo dentro del primer `rdf:Description`. Devuelve `None` cuando no puede
/// (XML mal formado o sin `rdf:Description`), para que [`update_xmp`] regenere.
fn rewrite_preserving(
    existing: &str,
    edit: Option<&SidecarEdit>,
    identity: Option<FileIdentity>,
) -> Option<String> {
    let (replace_rating, replace_tags, replace_date, replace_description, replace_develop) =
        match edit {
            Some(SidecarEdit::Rating(_)) => (true, false, false, false, false),
            Some(SidecarEdit::Tags(_)) => (false, true, false, false, false),
            Some(SidecarEdit::CaptureDate(_)) => (false, false, true, false, false),
            Some(SidecarEdit::Description(_)) => (false, false, false, true, false),
            Some(SidecarEdit::Develop(_)) => (false, false, false, false, true),
            // Re-sellado de sola identidad: no se reemplaza ninguna propiedad; el
            // `vsk:FileId` se maneja aparte por `replace_fileid` (abajo).
            None => (false, false, false, false, false),
        };
    // Cuando se estampa una identidad nueva, el `vsk:FileId` viejo se descarta
    // siempre (sea cual sea la edición) y se inyecta el actual: cada escritura
    // reafirma a qué archivo pertenece el sidecar. Sin identidad que estampar, el
    // `vsk:FileId` que hubiera se conserva como cualquier otra propiedad.
    let replace_fileid = identity.is_some();

    let mut reader = NsReader::from_str(existing);
    let mut writer = Writer::new(Vec::new());
    let mut injected = false;
    // Profundidad dentro de un subárbol que se está descartando (la propiedad
    // vieja): >0 mientras no se cierre.
    let mut skip_depth: usize = 0;
    // Balance de elementos abiertos en el input. quick-xml 0.42 no marca un
    // elemento sin cerrar al llegar a EOF (sólo los cierres de más o mal
    // apareados), así que se lleva la cuenta a mano: si al terminar quedó algo
    // abierto, el documento estaba truncado y se regenera en vez de escribir un
    // XMP incompleto como si fuera una edición exitosa.
    let mut open_depth: i64 = 0;

    loop {
        let event = reader.read_event().ok()?;
        match event {
            Event::Eof => break,
            Event::Start(e) => {
                open_depth += 1;
                if skip_depth > 0 {
                    skip_depth += 1;
                    continue;
                }
                let kind = classify_element(reader.resolver(), e.name());
                if is_replaced(
                    kind,
                    replace_rating,
                    replace_tags,
                    replace_date,
                    replace_description,
                    replace_develop,
                    replace_fileid,
                ) {
                    skip_depth = 1;
                    continue;
                }
                if kind == Prop::Description {
                    // Todo `rdf:Description` se reescribe para sacarle el atributo
                    // canónico de la propiedad editada (el `xmp:Rating`, o las fechas
                    // `exif:DateTimeOriginal`/`xmp:CreateDate`): si no, uno que esté en
                    // un segundo Description sobreviviría a un borrado y el reindex lo
                    // restauraría. La inyección va sólo en el primero.
                    let start = rewrite_description_start(
                        reader.resolver(),
                        &e,
                        replace_rating,
                        replace_date,
                    );
                    writer.write_event(Event::Start(start)).ok()?;
                    if !injected {
                        write_injected(&mut writer, edit, identity);
                        injected = true;
                    }
                    continue;
                }
                writer.write_event(Event::Start(e)).ok()?;
            }
            Event::Empty(e) => {
                // Un elemento vacío abre y cierra: no cambia `open_depth`.
                if skip_depth > 0 {
                    continue;
                }
                let kind = classify_element(reader.resolver(), e.name());
                if is_replaced(
                    kind,
                    replace_rating,
                    replace_tags,
                    replace_date,
                    replace_description,
                    replace_develop,
                    replace_fileid,
                ) {
                    continue;
                }
                if kind == Prop::Description {
                    let start = rewrite_description_start(
                        reader.resolver(),
                        &e,
                        replace_rating,
                        replace_date,
                    );
                    if !injected {
                        let end = start.to_end().into_owned();
                        writer.write_event(Event::Start(start)).ok()?;
                        write_injected(&mut writer, edit, identity);
                        writer.write_event(Event::End(end)).ok()?;
                        injected = true;
                    } else {
                        writer.write_event(Event::Empty(start)).ok()?;
                    }
                    continue;
                }
                writer.write_event(Event::Empty(e)).ok()?;
            }
            Event::End(e) => {
                open_depth -= 1;
                if skip_depth > 0 {
                    skip_depth -= 1;
                    continue;
                }
                writer.write_event(Event::End(e)).ok()?;
            }
            other => {
                if skip_depth > 0 {
                    continue;
                }
                writer.write_event(other).ok()?;
            }
        }
    }

    // Sin un `rdf:Description` donde insertar, o con elementos sin cerrar al
    // llegar a EOF, se regenera en vez de preservar un árbol incompleto.
    if !injected || open_depth != 0 {
        return None;
    }
    String::from_utf8(writer.into_inner()).ok()
}

/// ¿Este elemento es la propiedad vieja que la edición reemplaza (y por lo tanto
/// se descarta)?
fn is_replaced(
    kind: Prop,
    replace_rating: bool,
    replace_tags: bool,
    replace_date: bool,
    replace_description: bool,
    replace_develop: bool,
    replace_fileid: bool,
) -> bool {
    (replace_rating && kind == Prop::Rating)
        || (replace_tags && matches!(kind, Prop::Subject | Prop::Hierarchical))
        || (replace_date && matches!(kind, Prop::ExifDate | Prop::CreateDate))
        || (replace_description && kind == Prop::DcDescription)
        || (replace_develop && kind == Prop::Develop)
        || (replace_fileid && kind == Prop::FileId)
}

/// Reescribe el `<rdf:Description ...>` de apertura: saca el atributo canónico de
/// la propiedad que se edita (el `xmp:Rating` si se edita el puntaje, o las fechas
/// `exif:DateTimeOriginal`/`xmp:CreateDate` si se edita la fecha, para no dejar
/// dos) y reescribe el resto de los atributos tal cual.
///
/// No toca las declaraciones de namespace: la propiedad inyectada se declara sus
/// propios prefijos canónicos ([`write_injected`]), así que no importa a qué URI
/// ligue este `Description` los prefijos `xmp`/`dc`/`lr`/`exif`.
fn rewrite_description_start(
    resolver: &NamespaceResolver,
    e: &BytesStart,
    drop_rating_attr: bool,
    drop_date_attr: bool,
) -> BytesStart<'static> {
    let name = e.name();
    let mut out = BytesStart::new(name.as_ref().to_string());

    for attr in e.attributes().flatten() {
        let key = attr.key;
        let key_str = key.as_ref();
        if drop_rating_attr || drop_date_attr {
            let (res, local) = resolver.resolve_attribute(key);
            let local = local.as_ref();
            if drop_rating_attr && prop_matches(&res, local, NS_XMP, "Rating") {
                continue;
            }
            if drop_date_attr
                && (prop_matches(&res, local, NS_EXIF, "DateTimeOriginal")
                    || prop_matches(&res, local, NS_XMP, "CreateDate"))
            {
                continue;
            }
        }
        // Se desescapa el valor con la normalización de atributos de XML 1.0 y
        // `push_attribute` lo vuelve a escapar: así un valor con `&amp;` o `&lt;`
        // sobrevive sin duplicar el escape.
        let value = attr
            .normalized_value(XmlVersion::Implicit1_0)
            .map(|v| v.into_owned())
            .unwrap_or_else(|_| attr.value.clone().into_owned());
        out.push_attribute((key_str, value.as_str()));
    }
    out
}

/// Inyecta, como primeros hijos del `rdf:Description`, la propiedad nueva. Cada
/// elemento inyectado **declara sus propios namespaces canónicos**: así, aunque
/// el `Description` destino ligue `xmp`/`dc`/`lr`/`rdf` a otra URI, la propiedad
/// resuelve a la canónica y un lector por URI la reconoce (si no, el puntaje o
/// los tags se perderían en la próxima lectura). Son fragmentos ya bien formados
/// (el texto va escapado por `escape`), así que se escriben crudos en el buffer.
fn write_injected(
    writer: &mut Writer<Vec<u8>>,
    edit: Option<&SidecarEdit>,
    identity: Option<FileIdentity>,
) {
    let out = writer.get_mut();
    out.push(b'\n');
    // La identidad del archivo (si se está estampando una) va junto a la propiedad
    // editada, en el primer `rdf:Description`, con su namespace canónico. La vieja ya
    // se descartó (`is_replaced` la marca), así que acá se escribe sólo la actual.
    if let Some(id) = identity {
        let ns = format!("xmlns:vsk=\"{NS_VSK}\"");
        out.extend_from_slice(fileid_block(&ns, &id).as_bytes());
    }
    // Sin edición (`edit` es `None`) no se inyecta ninguna propiedad: sólo el `vsk:FileId`
    // de arriba, dejando el resto del árbol tal cual. (Hoy todos los escritores pasan una
    // edición; esta rama queda defensiva.)
    let Some(edit) = edit else {
        return;
    };
    match edit {
        SidecarEdit::Rating(Some(rating)) => {
            let rating = (*rating).min(5);
            out.extend_from_slice(
                format!("   <xmp:Rating xmlns:xmp=\"{NS_XMP}\">{rating}</xmp:Rating>\n").as_bytes(),
            );
        }
        // Quitar el puntaje: no se inyecta nada (el viejo ya se descartó).
        SidecarEdit::Rating(None) => {}
        SidecarEdit::Tags(tags) if !tags.is_empty() => {
            let dc_ns = format!("xmlns:dc=\"{NS_DC}\" xmlns:rdf=\"{NS_RDF}\"");
            let lr_ns = format!("xmlns:lr=\"{NS_LR}\" xmlns:rdf=\"{NS_RDF}\"");
            out.extend_from_slice(bag_block_ns("dc:subject", &dc_ns, tags).as_bytes());
            out.extend_from_slice(bag_block_ns("lr:hierarchicalSubject", &lr_ns, tags).as_bytes());
        }
        // Quitar las etiquetas: no se inyecta nada.
        SidecarEdit::Tags(_) => {}
        // La fecha va en las dos propiedades, cada una con su namespace canónico.
        SidecarEdit::CaptureDate(Some(date)) => {
            let date = escape(date);
            out.extend_from_slice(
                format!(
                    "   <exif:DateTimeOriginal xmlns:exif=\"{NS_EXIF}\">{date}</exif:DateTimeOriginal>\n"
                )
                .as_bytes(),
            );
            out.extend_from_slice(
                format!("   <xmp:CreateDate xmlns:xmp=\"{NS_XMP}\">{date}</xmp:CreateDate>\n")
                    .as_bytes(),
            );
        }
        // Quitar la fecha: no se inyecta nada (la vieja ya se descartó).
        SidecarEdit::CaptureDate(None) => {}
        // La descripción, con sus namespaces canónicos. Se normaliza acá también,
        // así una nota en blanco no inyecta un `dc:description` vacío (y `None`,
        // que quita la descripción, no inyecta nada: la vieja ya se descartó).
        SidecarEdit::Description(text) => {
            if let Some(text) = normalize_description(text.as_deref()) {
                let ns = format!("xmlns:dc=\"{NS_DC}\" xmlns:rdf=\"{NS_RDF}\"");
                out.extend_from_slice(description_block(&ns, &text).as_bytes());
            }
        }
        // Los parámetros de edición, con su namespace canónico. Unos parámetros que
        // equivalen a no editar (o `None`) no inyectan nada: el viejo ya se descartó.
        SidecarEdit::Develop(settings) => {
            if let Some(dev) = settings.as_ref().filter(|s| !s.is_identity()) {
                let ns = format!("xmlns:vsk=\"{NS_VSK}\"");
                out.extend_from_slice(develop_block(&ns, dev).as_bytes());
            }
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
            capture_date: None,
            description: None,
            develop: None,
            identity: None,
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
        let mut reader = NsReader::from_str(&xml);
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
        let xml = r#"<x:xmpmeta xmlns:x="adobe:ns:meta/"><rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#">
            <rdf:Description xmlns:xmp="http://ns.adobe.com/xap/1.0/"><xmp:Rating>2</xmp:Rating></rdf:Description>
            </rdf:RDF></x:xmpmeta>"#;
        assert_eq!(parse_xmp(xml).rating, Some(2));
    }

    #[test]
    fn el_puntaje_puede_venir_como_atributo_de_un_description_autocontenido() {
        let xml = r#"<rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#"><rdf:Description xmlns:xmp="http://ns.adobe.com/xap/1.0/" xmp:Rating="5"/></rdf:RDF>"#;
        assert_eq!(parse_xmp(xml).rating, Some(5));
    }

    #[test]
    fn un_puntaje_fuera_de_rango_o_no_numerico_se_descarta() {
        for malo in ["6", "-1", "99", "cuatro", "", "3.5"] {
            let attr = format!(
                r#"<rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#"><rdf:Description xmlns:xmp="http://ns.adobe.com/xap/1.0/" xmp:Rating="{malo}"/></rdf:RDF>"#
            );
            assert_eq!(parse_xmp(&attr).rating, None, "atributo {malo:?}");
            let elem = format!(
                r#"<rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#"><rdf:Description xmlns:xmp="http://ns.adobe.com/xap/1.0/"><xmp:Rating>{malo}</xmp:Rating></rdf:Description></rdf:RDF>"#
            );
            assert_eq!(parse_xmp(&elem).rating, None, "elemento {malo:?}");
        }
    }

    #[test]
    fn los_bordes_del_puntaje_valido_se_aceptan() {
        for (texto, esperado) in [("0", 0u8), ("5", 5u8), (" 4 ", 4u8)] {
            let xml = format!(
                r#"<rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#"><rdf:Description xmlns:xmp="http://ns.adobe.com/xap/1.0/" xmp:Rating="{texto}"/></rdf:RDF>"#
            );
            assert_eq!(parse_xmp(&xml).rating, Some(esperado));
        }
    }

    #[test]
    fn sin_dc_subject_los_tags_salen_de_hierarchical_subject() {
        let xml = r#"<rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#"><rdf:Description xmlns:lr="http://ns.adobe.com/lightroom/1.0/">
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
        let vacio = r#"<rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#"><rdf:Description/></rdf:RDF>"#;
        assert_eq!(parse_xmp(vacio), XmpMetadata::default());
    }

    #[test]
    fn un_xml_mal_formado_no_entra_en_panico_y_devuelve_lo_rescatado() {
        // Se corta a mitad: el puntaje y el primer tag ya se leyeron.
        let cortado = r#"<rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#"><rdf:Description xmlns:xmp="http://ns.adobe.com/xap/1.0/" xmp:Rating="4">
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
        let xml = r#"<rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#"><rdf:Description>
            <dc:creator><rdf:Seq><rdf:li>Autor</rdf:li></rdf:Seq></dc:creator>
            </rdf:Description></rdf:RDF>"#;
        assert!(parse_xmp(xml).tags.is_empty());
    }

    #[test]
    fn una_entidad_de_dtd_no_se_expande() {
        let xml = r#"<!DOCTYPE x [<!ENTITY secreto "FILTRADO">]>
            <rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#"><rdf:Description><dc:subject><rdf:Bag>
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
            capture_date: None,
            description: None,
            develop: None,
            identity: None,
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

    // ── namespaces: el match es por URI, no por prefijo ───────────────────────

    const RDF_URI: &str = "http://www.w3.org/1999/02/22-rdf-syntax-ns#";

    #[test]
    fn un_rating_de_otro_namespace_no_se_lee_como_puntaje() {
        let atributo = format!(
            r#"<rdf:RDF xmlns:rdf="{RDF_URI}"><rdf:Description xmlns:o="urn:other" o:Rating="4"/></rdf:RDF>"#
        );
        assert_eq!(parse_xmp(&atributo).rating, None);
        let elemento = format!(
            r#"<rdf:RDF xmlns:rdf="{RDF_URI}"><rdf:Description xmlns:o="urn:other"><o:Rating>4</o:Rating></rdf:Description></rdf:RDF>"#
        );
        assert_eq!(parse_xmp(&elemento).rating, None);
    }

    #[test]
    fn el_puntaje_se_lee_bajo_cualquier_prefijo_ligado_a_la_uri_canonica() {
        let atributo = format!(
            r#"<rdf:RDF xmlns:rdf="{RDF_URI}"><rdf:Description xmlns:raro="http://ns.adobe.com/xap/1.0/" raro:Rating="4"/></rdf:RDF>"#
        );
        assert_eq!(parse_xmp(&atributo).rating, Some(4));
        let elemento = format!(
            r#"<rdf:RDF xmlns:rdf="{RDF_URI}"><rdf:Description xmlns:raro="http://ns.adobe.com/xap/1.0/"><raro:Rating>2</raro:Rating></rdf:Description></rdf:RDF>"#
        );
        assert_eq!(parse_xmp(&elemento).rating, Some(2));
    }

    #[test]
    fn el_rating_ajeno_no_pisa_al_canonico() {
        let xml = format!(
            r#"<rdf:RDF xmlns:rdf="{RDF_URI}"><rdf:Description xmlns:o="urn:other" xmlns:xmp="http://ns.adobe.com/xap/1.0/" o:Rating="1" xmp:Rating="5"/></rdf:RDF>"#
        );
        assert_eq!(parse_xmp(&xml).rating, Some(5));
    }

    #[test]
    fn un_subject_de_otro_namespace_no_aporta_tags_pero_el_canonico_si() {
        let ajeno = format!(
            r#"<rdf:RDF xmlns:rdf="{RDF_URI}"><rdf:Description xmlns:o="urn:other">
            <o:subject><rdf:Bag><rdf:li>Ajeno</rdf:li></rdf:Bag></o:subject>
            </rdf:Description></rdf:RDF>"#
        );
        assert!(parse_xmp(&ajeno).tags.is_empty());

        let canonico = format!(
            r#"<rdf:RDF xmlns:rdf="{RDF_URI}"><rdf:Description xmlns:d="http://purl.org/dc/elements/1.1/">
            <d:subject><rdf:Bag><rdf:li>Propio</rdf:li></rdf:Bag></d:subject>
            </rdf:Description></rdf:RDF>"#
        );
        assert_eq!(parse_xmp(&canonico).tags, tags(&["Propio"]));
    }

    #[test]
    fn un_hierarchical_subject_de_otro_namespace_no_aporta_tags() {
        let xml = format!(
            r#"<rdf:RDF xmlns:rdf="{RDF_URI}"><rdf:Description xmlns:o="urn:other">
            <o:hierarchicalSubject><rdf:Bag><rdf:li>A|B</rdf:li></rdf:Bag></o:hierarchicalSubject>
            </rdf:Description></rdf:RDF>"#
        );
        assert!(parse_xmp(&xml).tags.is_empty());
    }

    #[test]
    fn un_li_de_otro_namespace_dentro_de_la_bolsa_no_es_un_tag() {
        let xml = format!(
            r#"<rdf:RDF xmlns:rdf="{RDF_URI}"><rdf:Description xmlns:dc="http://purl.org/dc/elements/1.1/" xmlns:o="urn:other">
            <dc:subject><rdf:Bag><o:li>Falso</o:li><rdf:li>Real</rdf:li></rdf:Bag></dc:subject>
            </rdf:Description></rdf:RDF>"#
        );
        assert_eq!(parse_xmp(&xml).tags, tags(&["Real"]));
    }

    // ── update_xmp: edita un campo y preserva el resto del árbol ──────────────

    const REGIONES: &str = r#"<?xpacket begin="" id="W5M0MpCehiHzreSzNTczkc9d"?>
<x:xmpmeta xmlns:x="adobe:ns:meta/">
 <rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#">
  <rdf:Description rdf:about=""
    xmlns:xmp="http://ns.adobe.com/xap/1.0/"
    xmlns:dc="http://purl.org/dc/elements/1.1/"
    xmlns:mwg-rs="http://www.metadataworkinggroup.com/schemas/regions/"
    xmlns:stArea="http://ns.adobe.com/xmp/sType/Area#"
    xmp:Rating="2">
   <dc:description>
    <rdf:Alt><rdf:li xml:lang="x-default">Foto de la fiesta</rdf:li></rdf:Alt>
   </dc:description>
   <dc:subject>
    <rdf:Bag><rdf:li>Fiesta</rdf:li></rdf:Bag>
   </dc:subject>
   <mwg-rs:Regions>
    <rdf:Description>
     <mwg-rs:RegionList>
      <rdf:Bag><rdf:li><rdf:Description mwg-rs:Name="Ana" mwg-rs:Type="Face"/></rdf:li></rdf:Bag>
     </mwg-rs:RegionList>
    </rdf:Description>
   </mwg-rs:Regions>
  </rdf:Description>
 </rdf:RDF>
</x:xmpmeta>
<?xpacket end="w"?>"#;

    fn assert_conserva_lo_ajeno(xml: &str) {
        assert!(xml.contains("mwg-rs:Regions"), "se perdió Regions:\n{xml}");
        assert!(
            xml.contains(r#"mwg-rs:Name="Ana""#),
            "se perdió la cara:\n{xml}"
        );
        assert!(
            xml.contains("Foto de la fiesta"),
            "se perdió la descripción:\n{xml}"
        );
        assert!(xml.contains("<?xpacket"), "se perdió el xpacket:\n{xml}");
    }

    #[test]
    fn editar_el_puntaje_conserva_lo_ajeno_y_las_etiquetas() {
        let xml = update_xmp(REGIONES, &SidecarEdit::Rating(Some(5)));
        assert_conserva_lo_ajeno(&xml);
        let m = parse_xmp(&xml);
        assert_eq!(m.rating, Some(5));
        assert_eq!(m.tags, tags(&["Fiesta"]));
    }

    #[test]
    fn editar_las_etiquetas_conserva_lo_ajeno_y_el_puntaje() {
        let xml = update_xmp(REGIONES, &SidecarEdit::Tags(tags(&["Mar", "Sol"])));
        assert_conserva_lo_ajeno(&xml);
        let m = parse_xmp(&xml);
        assert_eq!(m.rating, Some(2));
        assert_eq!(m.tags, tags(&["Mar", "Sol"]));
        assert!(!xml.contains("Fiesta"), "la etiqueta vieja sigue:\n{xml}");
    }

    #[test]
    fn editar_el_puntaje_no_deja_dos_puntajes() {
        let xml = update_xmp(REGIONES, &SidecarEdit::Rating(Some(4)));
        assert_eq!(
            xml.matches("Rating").count(),
            2,
            "apertura y cierre del único:\n{xml}"
        );
        assert!(
            !xml.contains(r#"xmp:Rating="2""#),
            "quedó el atributo viejo:\n{xml}"
        );
    }

    #[test]
    fn editar_el_puntaje_de_digikam_conserva_la_jerarquia() {
        let xml = update_xmp(DIGIKAM, &SidecarEdit::Rating(Some(1)));
        assert!(
            xml.contains("Lugares|Playa"),
            "se perdió la jerarquía:\n{xml}"
        );
        assert!(xml.contains("lr:hierarchicalSubject"));
        assert!(xml.contains("digiKam"), "se perdió el namespace de digiKam");
        let m = parse_xmp(&xml);
        assert_eq!(m.rating, Some(1));
        assert_eq!(m.tags, tags(&["Playa", "Cumpleaños"]));
    }

    #[test]
    fn editar_las_etiquetas_de_digikam_conserva_el_puntaje_y_reemplaza_la_jerarquia() {
        let xml = update_xmp(DIGIKAM, &SidecarEdit::Tags(tags(&["Nieve"])));
        let m = parse_xmp(&xml);
        assert_eq!(m.rating, Some(3));
        assert_eq!(m.tags, tags(&["Nieve"]));
        assert!(
            !xml.contains("Lugares|Playa"),
            "quedó la jerarquía vieja:\n{xml}"
        );
        assert!(!xml.contains("Cumpleaños"));
    }

    #[test]
    fn quitar_el_puntaje_conserva_lo_demas() {
        let xml = update_xmp(REGIONES, &SidecarEdit::Rating(None));
        assert_conserva_lo_ajeno(&xml);
        let m = parse_xmp(&xml);
        assert_eq!(m.rating, None);
        assert_eq!(m.tags, tags(&["Fiesta"]));
        assert!(!xml.contains("Rating"), "quedó rastro del puntaje:\n{xml}");
    }

    #[test]
    fn quitar_las_etiquetas_conserva_el_puntaje_y_lo_ajeno() {
        let xml = update_xmp(REGIONES, &SidecarEdit::Tags(Vec::new()));
        assert_conserva_lo_ajeno(&xml);
        let m = parse_xmp(&xml);
        assert_eq!(m.rating, Some(2));
        assert!(m.tags.is_empty());
        assert!(
            !xml.contains("dc:subject") && !xml.contains("Fiesta"),
            "{xml}"
        );
    }

    #[test]
    fn quitar_las_etiquetas_de_digikam_saca_tambien_la_jerarquia() {
        let xml = update_xmp(DIGIKAM, &SidecarEdit::Tags(Vec::new()));
        assert!(!xml.contains("hierarchicalSubject"), "{xml}");
        assert_eq!(parse_xmp(&xml).rating, Some(3));
    }

    #[test]
    fn el_resultado_de_editar_es_xml_bien_formado() {
        for edit in [
            SidecarEdit::Rating(Some(3)),
            SidecarEdit::Rating(None),
            SidecarEdit::Tags(tags(&["a & b", "<x>"])),
            SidecarEdit::Tags(Vec::new()),
        ] {
            for base in [REGIONES, DIGIKAM] {
                let xml = update_xmp(base, &edit);
                let mut reader = quick_xml::Reader::from_str(&xml);
                loop {
                    match reader.read_event() {
                        Ok(Event::Eof) => break,
                        Ok(_) => {}
                        Err(e) => panic!("XML mal formado tras {edit:?}: {e}\n{xml}"),
                    }
                }
            }
        }
    }

    #[test]
    fn editar_dos_veces_seguidas_da_el_ultimo_valor_sin_acumular() {
        let uno = update_xmp(REGIONES, &SidecarEdit::Rating(Some(1)));
        let dos = update_xmp(&uno, &SidecarEdit::Rating(Some(5)));
        let tres = update_xmp(&dos, &SidecarEdit::Tags(tags(&["A"])));
        let cuatro = update_xmp(&tres, &SidecarEdit::Tags(tags(&["B", "C"])));
        let m = parse_xmp(&cuatro);
        assert_eq!(m.rating, Some(5));
        assert_eq!(m.tags, tags(&["B", "C"]));
        assert_conserva_lo_ajeno(&cuatro);
        assert_eq!(cuatro.matches("<dc:subject ").count(), 1, "{cuatro}");
    }

    #[test]
    fn un_puntaje_mayor_a_cinco_se_recorta_al_editar() {
        let xml = update_xmp(REGIONES, &SidecarEdit::Rating(Some(9)));
        assert_eq!(parse_xmp(&xml).rating, Some(5));
    }

    #[test]
    fn las_etiquetas_editadas_se_escapan() {
        let xml = update_xmp(REGIONES, &SidecarEdit::Tags(tags(&["Tom & Jerry", "<b>"])));
        assert_eq!(parse_xmp(&xml).tags, tags(&["Tom & Jerry", "<b>"]));
    }

    #[test]
    fn los_atributos_con_entidades_del_description_sobreviven_a_la_edicion() {
        let base = format!(
            r#"<rdf:RDF xmlns:rdf="{RDF_URI}"><rdf:Description xmlns:o="urn:other" o:Titulo="a &amp; b &lt; c"/></rdf:RDF>"#
        );
        let xml = update_xmp(&base, &SidecarEdit::Rating(Some(3)));
        assert!(xml.contains(r#"o:Titulo="a &amp; b &lt; c""#), "{xml}");
        assert_eq!(parse_xmp(&xml).rating, Some(3));
    }

    #[test]
    fn un_description_autocontenido_recibe_la_propiedad_nueva() {
        let base = format!(
            r#"<rdf:RDF xmlns:rdf="{RDF_URI}"><rdf:Description xmlns:xmp="http://ns.adobe.com/xap/1.0/" xmp:Rating="1"/></rdf:RDF>"#
        );
        let xml = update_xmp(&base, &SidecarEdit::Tags(tags(&["Mar"])));
        let m = parse_xmp(&xml);
        assert_eq!(m.rating, Some(1));
        assert_eq!(m.tags, tags(&["Mar"]));
    }

    #[test]
    fn un_description_autocontenido_sin_namespaces_declara_los_necesarios() {
        let base = format!(r#"<rdf:RDF xmlns:rdf="{RDF_URI}"><rdf:Description/></rdf:RDF>"#);
        let xml = update_xmp(&base, &SidecarEdit::Rating(Some(4)));
        assert!(xml.contains("xmlns:xmp="), "{xml}");
        assert_eq!(parse_xmp(&xml).rating, Some(4));
        let xml = update_xmp(&base, &SidecarEdit::Tags(tags(&["Mar"])));
        assert!(
            xml.contains("xmlns:dc=") && xml.contains("xmlns:lr="),
            "{xml}"
        );
        assert_eq!(parse_xmp(&xml).tags, tags(&["Mar"]));
    }

    #[test]
    fn un_puntaje_bajo_otro_prefijo_canonico_se_reemplaza_y_no_se_duplica() {
        let base = format!(
            r#"<rdf:RDF xmlns:rdf="{RDF_URI}"><rdf:Description xmlns:raro="http://ns.adobe.com/xap/1.0/"><raro:Rating>1</raro:Rating></rdf:Description></rdf:RDF>"#
        );
        let xml = update_xmp(&base, &SidecarEdit::Rating(Some(4)));
        assert!(!xml.contains("raro:Rating"), "quedó el viejo:\n{xml}");
        assert_eq!(parse_xmp(&xml).rating, Some(4));
    }

    #[test]
    fn un_rating_ajeno_no_se_descarta_al_editar_el_puntaje() {
        let base = format!(
            r#"<rdf:RDF xmlns:rdf="{RDF_URI}"><rdf:Description xmlns:o="urn:other"><o:Rating>9</o:Rating></rdf:Description></rdf:RDF>"#
        );
        let xml = update_xmp(&base, &SidecarEdit::Rating(Some(2)));
        assert!(xml.contains("<o:Rating>9</o:Rating>"), "{xml}");
        assert_eq!(parse_xmp(&xml).rating, Some(2));
    }

    #[test]
    fn solo_se_inyecta_en_el_primer_description() {
        let base = format!(
            r#"<rdf:RDF xmlns:rdf="{RDF_URI}"><rdf:Description xmlns:o="urn:other"><o:A>1</o:A></rdf:Description><rdf:Description xmlns:o="urn:other"><o:B>2</o:B></rdf:Description></rdf:RDF>"#
        );
        let xml = update_xmp(&base, &SidecarEdit::Rating(Some(3)));
        assert_eq!(xml.matches("<xmp:Rating ").count(), 1, "{xml}");
        assert!(xml.contains("<o:A>1</o:A>") && xml.contains("<o:B>2</o:B>"));
    }

    #[test]
    fn sin_sidecar_previo_se_crea_uno_nuevo() {
        let xml = update_xmp("", &SidecarEdit::Rating(Some(3)));
        assert_eq!(parse_xmp(&xml), meta(Some(3), &[]));
        let xml = update_xmp("", &SidecarEdit::Tags(tags(&["Mar"])));
        assert_eq!(parse_xmp(&xml), meta(None, &["Mar"]));
    }

    #[test]
    fn un_xml_roto_se_regenera_rescatando_lo_que_se_pueda() {
        let roto = format!(
            r#"<rdf:RDF xmlns:rdf="{RDF_URI}"><rdf:Description xmlns:xmp="http://ns.adobe.com/xap/1.0/" xmp:Rating="4"><dc:subject><rdf:Bag><rdf:li>Playa</rdf:li></rdf:Bag></dc:subject></rdf:Descript"#
        );
        let xml = update_xmp(&roto, &SidecarEdit::Tags(tags(&["Mar"])));
        let m = parse_xmp(&xml);
        assert_eq!(m.rating, Some(4), "se rescata el puntaje:\n{xml}");
        assert_eq!(m.tags, tags(&["Mar"]));

        let xml = update_xmp("<a><b></a></b>", &SidecarEdit::Rating(Some(2)));
        assert_eq!(parse_xmp(&xml), meta(Some(2), &[]));
    }

    #[test]
    fn un_xml_sin_description_se_regenera() {
        let sin = format!(r#"<rdf:RDF xmlns:rdf="{RDF_URI}"><otra/></rdf:RDF>"#);
        let xml = update_xmp(&sin, &SidecarEdit::Rating(Some(3)));
        assert_eq!(parse_xmp(&xml).rating, Some(3));
        assert!(xml.contains("rdf:Description"), "{xml}");
    }

    #[test]
    fn texto_que_no_es_xml_se_regenera_en_vez_de_entrar_en_panico() {
        let xml = update_xmp("esto no es xmp", &SidecarEdit::Tags(tags(&["Mar"])));
        assert_eq!(parse_xmp(&xml), meta(None, &["Mar"]));
    }

    // ── helpers de I/O crudo ──────────────────────────────────────────────────

    #[test]
    fn el_sidecar_crudo_devuelve_el_texto_tal_cual_y_none_si_no_existe() {
        let dir = Temporal::nuevo("crudo");
        let img = dir.imagen("a.jpg");
        assert!(read_sidecar_raw(&img).unwrap().is_none());
        write_sidecar_atomic(&img, "<x/>  \n").unwrap();
        assert_eq!(read_sidecar_raw(&img).unwrap().as_deref(), Some("<x/>  \n"));
    }

    #[test]
    fn el_sidecar_crudo_ilegible_da_error_y_no_none() {
        let dir = Temporal::nuevo("crudo-ilegible");
        let img = dir.imagen("a.jpg");
        // Un directorio donde debería haber un archivo: la lectura falla con
        // un error que no es NotFound.
        std::fs::create_dir(sidecar_path(&img)).unwrap();
        assert!(read_sidecar_raw(&img).is_err());
    }

    #[test]
    fn la_escritura_atomica_en_un_directorio_inexistente_da_error() {
        let dir = Temporal::nuevo("atomico-sin-dir");
        let img = dir.0.join("no-existe").join("a.jpg");
        assert!(write_sidecar_atomic(&img, "<x/>").is_err());
    }

    // ── la propiedad inyectada declara su namespace canónico ──────────────────

    #[test]
    fn el_puntaje_inyectado_se_lee_aunque_el_description_ligue_xmp_a_otra_uri() {
        let base = format!(
            r#"<rdf:RDF xmlns:rdf="{RDF_URI}"><rdf:Description xmlns:xmp="urn:mal" xmlns:o="urn:other"><o:Dato>cara</o:Dato></rdf:Description></rdf:RDF>"#
        );
        let xml = update_xmp(&base, &SidecarEdit::Rating(Some(4)));
        assert_eq!(parse_xmp(&xml).rating, Some(4), "{xml}");
        assert!(xml.contains("<o:Dato>cara</o:Dato>"), "{xml}");
    }

    #[test]
    fn las_etiquetas_inyectadas_se_leen_aunque_el_description_ligue_dc_y_lr_a_otra_uri() {
        let base = format!(
            r#"<rdf:RDF xmlns:rdf="{RDF_URI}"><rdf:Description xmlns:dc="urn:mal" xmlns:lr="urn:mal2" xmlns:o="urn:other"><o:Dato>cara</o:Dato></rdf:Description></rdf:RDF>"#
        );
        let xml = update_xmp(&base, &SidecarEdit::Tags(tags(&["T"])));
        assert_eq!(parse_xmp(&xml).tags, tags(&["T"]), "{xml}");
        // Cada propiedad declara su namespace: no depende del `rdf:Description`.
        assert!(xml.contains("<dc:subject xmlns:dc="), "{xml}");
        assert!(xml.contains("<lr:hierarchicalSubject xmlns:lr="), "{xml}");
        assert!(xml.contains("<o:Dato>cara</o:Dato>"), "{xml}");
    }

    // ── quitar el puntaje alcanza a todos los rdf:Description ─────────────────

    #[test]
    fn quitar_el_puntaje_saca_el_atributo_de_un_segundo_description() {
        let base = format!(
            r#"<rdf:RDF xmlns:rdf="{RDF_URI}"><rdf:Description xmlns:xmp="http://ns.adobe.com/xap/1.0/" xmlns:o="urn:other"><o:A>1</o:A></rdf:Description><rdf:Description xmlns:xmp="http://ns.adobe.com/xap/1.0/" xmp:Rating="2"/></rdf:RDF>"#
        );
        let xml = update_xmp(&base, &SidecarEdit::Rating(None));
        assert_eq!(parse_xmp(&xml).rating, None, "{xml}");
        assert!(xml.contains("<o:A>1</o:A>"), "{xml}");
    }

    #[test]
    fn quitar_el_puntaje_saca_el_elemento_hijo_de_un_segundo_description() {
        let base = format!(
            r#"<rdf:RDF xmlns:rdf="{RDF_URI}"><rdf:Description xmlns:xmp="http://ns.adobe.com/xap/1.0/"/><rdf:Description xmlns:xmp="http://ns.adobe.com/xap/1.0/"><xmp:Rating>2</xmp:Rating></rdf:Description></rdf:RDF>"#
        );
        let xml = update_xmp(&base, &SidecarEdit::Rating(None));
        assert_eq!(parse_xmp(&xml).rating, None, "{xml}");
    }

    #[test]
    fn fijar_el_puntaje_no_deja_el_viejo_en_un_segundo_description() {
        let base = format!(
            r#"<rdf:RDF xmlns:rdf="{RDF_URI}"><rdf:Description xmlns:xmp="http://ns.adobe.com/xap/1.0/"/><rdf:Description xmlns:xmp="http://ns.adobe.com/xap/1.0/" xmp:Rating="2"/></rdf:RDF>"#
        );
        let xml = update_xmp(&base, &SidecarEdit::Rating(Some(5)));
        assert_eq!(parse_xmp(&xml).rating, Some(5), "{xml}");
        assert!(!xml.contains(r#"xmp:Rating="2""#), "{xml}");
    }

    // ── un documento truncado no se reescribe a medias ────────────────────────

    #[test]
    fn un_description_sin_cerrar_se_regenera_en_vez_de_escribir_xml_incompleto() {
        let truncado = format!(
            r#"<rdf:RDF xmlns:rdf="{RDF_URI}"><rdf:Description xmlns:xmp="http://ns.adobe.com/xap/1.0/" xmlns:o="urn:other"><o:A>1</o:A>"#
        );
        let xml = update_xmp(&truncado, &SidecarEdit::Rating(Some(3)));
        // quick-xml no marca como error un elemento sin cerrar al llegar a EOF:
        // se balancean a mano las aperturas y los cierres.
        let mut reader = quick_xml::NsReader::from_str(&xml);
        let mut profundidad = 0i64;
        loop {
            match reader.read_event() {
                Ok(Event::Eof) => break,
                Ok(Event::Start(_)) => profundidad += 1,
                Ok(Event::End(_)) => profundidad -= 1,
                Ok(_) => {}
                Err(e) => panic!("XML mal formado: {e}\n{xml}"),
            }
        }
        assert_eq!(profundidad, 0, "quedaron elementos sin cerrar:\n{xml}");
        assert_eq!(parse_xmp(&xml).rating, Some(3), "{xml}");
    }

    // ---- Fecha de captura (#91) ----

    fn con_fecha(rating: Option<u8>, t: &[&str], fecha: &str) -> XmpMetadata {
        XmpMetadata {
            rating,
            tags: tags(t),
            capture_date: Some(fecha.to_string()),
            description: None,
            develop: None,
            identity: None,
        }
    }

    #[test]
    fn la_fecha_hace_roundtrip_por_build_y_parse() {
        for fecha in ["2024-03-15T10:30:05", "1987-06", "1987"] {
            let xml = build_xmp(&con_fecha(Some(4), &["playa"], fecha));
            let leido = parse_xmp(&xml);
            assert_eq!(leido.capture_date.as_deref(), Some(fecha), "{xml}");
            assert_eq!(leido.rating, Some(4));
            assert_eq!(leido.tags, tags(&["playa"]));
        }
    }

    #[test]
    fn sin_fecha_el_xmp_no_escribe_las_propiedades() {
        let xml = build_xmp(&meta(Some(3), &[]));
        assert!(!xml.contains("DateTimeOriginal"), "{xml}");
        assert!(!xml.contains("CreateDate"), "{xml}");
        assert_eq!(parse_xmp(&xml).capture_date, None);
    }

    #[test]
    fn la_fecha_se_lee_de_un_elemento_de_exif() {
        let xml = r#"<x:xmpmeta xmlns:x="adobe:ns:meta/"><rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#"><rdf:Description xmlns:exif="http://ns.adobe.com/exif/1.0/"><exif:DateTimeOriginal>2020-01-02T03:04:05</exif:DateTimeOriginal></rdf:Description></rdf:RDF></x:xmpmeta>"#;
        assert_eq!(
            parse_xmp(xml).capture_date.as_deref(),
            Some("2020-01-02T03:04:05")
        );
    }

    #[test]
    fn la_fecha_se_lee_de_un_atributo_del_description() {
        let xml = r#"<x:xmpmeta xmlns:x="adobe:ns:meta/"><rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#"><rdf:Description xmlns:exif="http://ns.adobe.com/exif/1.0/" exif:DateTimeOriginal="2020-01-02T03:04:05"/></rdf:RDF></x:xmpmeta>"#;
        assert_eq!(
            parse_xmp(xml).capture_date.as_deref(),
            Some("2020-01-02T03:04:05")
        );
    }

    #[test]
    fn la_fecha_cae_a_xmp_create_date_si_no_hay_exif() {
        let xml = r#"<x:xmpmeta xmlns:x="adobe:ns:meta/"><rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#"><rdf:Description xmlns:xmp="http://ns.adobe.com/xap/1.0/"><xmp:CreateDate>1999-12-31</xmp:CreateDate></rdf:Description></rdf:RDF></x:xmpmeta>"#;
        assert_eq!(parse_xmp(xml).capture_date.as_deref(), Some("1999-12-31"));
    }

    #[test]
    fn la_fecha_de_exif_gana_sobre_la_de_xmp() {
        let xml = r#"<x:xmpmeta xmlns:x="adobe:ns:meta/"><rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#"><rdf:Description xmlns:xmp="http://ns.adobe.com/xap/1.0/" xmlns:exif="http://ns.adobe.com/exif/1.0/"><xmp:CreateDate>1999-12-31</xmp:CreateDate><exif:DateTimeOriginal>2001-02-03</exif:DateTimeOriginal></rdf:Description></rdf:RDF></x:xmpmeta>"#;
        assert_eq!(parse_xmp(xml).capture_date.as_deref(), Some("2001-02-03"));
    }

    #[test]
    fn una_fecha_vacia_no_cuenta() {
        let xml = r#"<x:xmpmeta xmlns:x="adobe:ns:meta/"><rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#"><rdf:Description xmlns:exif="http://ns.adobe.com/exif/1.0/"><exif:DateTimeOriginal>  </exif:DateTimeOriginal></rdf:Description></rdf:RDF></x:xmpmeta>"#;
        assert_eq!(parse_xmp(xml).capture_date, None);
    }

    #[test]
    fn editar_la_fecha_conserva_el_puntaje_y_los_tags() {
        let base = build_xmp(&meta(Some(5), &["playa", "familia"]));

        let editado = update_xmp(
            &base,
            &SidecarEdit::CaptureDate(Some("2024-03-15T10:30:05".to_string())),
        );

        let leido = parse_xmp(&editado);
        assert_eq!(leido.capture_date.as_deref(), Some("2024-03-15T10:30:05"));
        assert_eq!(leido.rating, Some(5));
        assert_eq!(leido.tags, tags(&["playa", "familia"]));
    }

    #[test]
    fn editar_la_fecha_en_un_sidecar_nuevo_lo_crea() {
        let editado = update_xmp("", &SidecarEdit::CaptureDate(Some("1987".to_string())));
        assert_eq!(parse_xmp(&editado).capture_date.as_deref(), Some("1987"));
    }

    #[test]
    fn editar_la_fecha_reemplaza_la_anterior_sin_duplicarla() {
        let base = build_xmp(&con_fecha(None, &[], "2000-01-01T00:00:00"));

        let editado = update_xmp(
            &base,
            &SidecarEdit::CaptureDate(Some("2024-03-15T10:30:05".to_string())),
        );

        assert_eq!(
            editado.matches("</exif:DateTimeOriginal>").count(),
            1,
            "{editado}"
        );
        assert_eq!(editado.matches("</xmp:CreateDate>").count(), 1, "{editado}");
        assert!(!editado.contains("2000-01-01"), "{editado}");
        assert_eq!(
            parse_xmp(&editado).capture_date.as_deref(),
            Some("2024-03-15T10:30:05")
        );
    }

    #[test]
    fn limpiar_la_fecha_la_quita_y_conserva_lo_demas() {
        let base = build_xmp(&con_fecha(Some(2), &["x"], "2024-03-15T10:30:05"));

        let editado = update_xmp(&base, &SidecarEdit::CaptureDate(None));

        let leido = parse_xmp(&editado);
        assert_eq!(leido.capture_date, None, "{editado}");
        assert_eq!(leido.rating, Some(2));
        assert_eq!(leido.tags, tags(&["x"]));
    }

    #[test]
    fn limpiar_la_fecha_quita_tambien_la_que_viene_como_atributo() {
        let xml = r#"<x:xmpmeta xmlns:x="adobe:ns:meta/"><rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#"><rdf:Description xmlns:exif="http://ns.adobe.com/exif/1.0/" exif:DateTimeOriginal="2020-01-02T03:04:05"/></rdf:RDF></x:xmpmeta>"#;
        let editado = update_xmp(xml, &SidecarEdit::CaptureDate(None));
        assert_eq!(parse_xmp(&editado).capture_date, None, "{editado}");
    }

    #[test]
    fn editar_el_puntaje_conserva_la_fecha() {
        let base = build_xmp(&con_fecha(None, &[], "2024-03-15T10:30:05"));
        let editado = update_xmp(&base, &SidecarEdit::Rating(Some(4)));
        let leido = parse_xmp(&editado);
        assert_eq!(leido.rating, Some(4));
        assert_eq!(leido.capture_date.as_deref(), Some("2024-03-15T10:30:05"));
    }

    #[test]
    fn la_fecha_con_caracteres_especiales_se_escapa_al_escribir() {
        let xml = build_xmp(&con_fecha(None, &[], "a&b<c"));
        assert!(xml.contains("a&amp;b&lt;c"), "{xml}");
        assert!(!xml.contains("a&b<c"), "{xml}");
    }

    #[test]
    fn la_fecha_con_caracteres_especiales_vuelve_igual_tras_parsear() {
        let xml = build_xmp(&con_fecha(None, &[], "a&b<c"));
        assert_eq!(
            parse_xmp(&xml).capture_date.as_deref(),
            Some("a&b<c"),
            "{xml}"
        );
    }

    // ---- Descripción o nota por elemento (#88) ----

    const NS_PREFIJO: &str = r#"xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#" xmlns:dc="http://purl.org/dc/elements/1.1/""#;

    /// Un documento mínimo con `cuerpo` dentro de un `rdf:Description`.
    fn doc_con(cuerpo: &str) -> String {
        format!(
            r#"<rdf:RDF {NS_PREFIJO}><rdf:Description rdf:about="">{cuerpo}</rdf:Description></rdf:RDF>"#
        )
    }

    fn con_descripcion(texto: &str) -> XmpMetadata {
        XmpMetadata {
            rating: None,
            tags: Vec::new(),
            capture_date: None,
            description: Some(texto.to_string()),
            develop: None,
            identity: None,
        }
    }

    fn descripcion_de(xml: &str) -> Option<String> {
        parse_xmp(xml).description
    }

    fn cuenta(xml: &str, aguja: &str) -> usize {
        xml.matches(aguja).count()
    }

    // normalize_description

    #[test]
    fn normalizar_la_descripcion_sin_valor_da_none() {
        assert_eq!(normalize_description(None), None);
    }

    #[test]
    fn normalizar_una_descripcion_en_blanco_da_none() {
        assert_eq!(normalize_description(Some("")), None);
        assert_eq!(normalize_description(Some("   \t\n ")), None);
    }

    #[test]
    fn normalizar_la_descripcion_recorta_los_extremos() {
        assert_eq!(
            normalize_description(Some("  hola  ")).as_deref(),
            Some("hola")
        );
    }

    #[test]
    fn normalizar_la_descripcion_conserva_acentos_y_emojis() {
        assert_eq!(
            normalize_description(Some(" Cumpleaños de Ñandú 🎂 ")).as_deref(),
            Some("Cumpleaños de Ñandú 🎂")
        );
    }

    #[test]
    fn normalizar_la_descripcion_quita_los_caracteres_que_xml_no_admite() {
        assert_eq!(
            normalize_description(Some("a\u{0}b\u{8}c")).as_deref(),
            Some("abc")
        );
    }

    #[test]
    fn una_descripcion_solo_de_caracteres_invalidos_da_none() {
        assert_eq!(normalize_description(Some("\u{0}\u{8} ")), None);
    }

    #[test]
    fn normalizar_la_descripcion_conserva_los_saltos_de_linea_internos() {
        assert_eq!(
            normalize_description(Some("\nlinea 1\nlinea 2\n")).as_deref(),
            Some("linea 1\nlinea 2")
        );
    }

    // build_xmp

    #[test]
    fn el_xmp_con_descripcion_la_escribe_como_lang_alt_x_default() {
        let xml = build_xmp(&con_descripcion("Atardecer"));
        assert!(xml.contains("<dc:description>"), "{xml}");
        assert!(xml.contains("<rdf:Alt>"), "{xml}");
        assert!(
            xml.contains(r#"<rdf:li xml:lang="x-default">Atardecer</rdf:li>"#),
            "{xml}"
        );
    }

    #[test]
    fn el_xmp_sin_descripcion_no_escribe_dc_description() {
        assert!(!build_xmp(&meta(Some(3), &["a"])).contains("dc:description"));
    }

    #[test]
    fn el_xmp_con_descripcion_en_blanco_no_escribe_dc_description() {
        let xml = build_xmp(&con_descripcion("  \n "));
        assert!(!xml.contains("dc:description"), "{xml}");
        assert!(!xml.contains("rdf:Alt"), "{xml}");
    }

    #[test]
    fn el_xmp_escapa_los_caracteres_especiales_de_la_descripcion() {
        let xml = build_xmp(&con_descripcion(r#"a<b & "c" > d"#));
        assert!(
            xml.contains("a&lt;b &amp; &quot;c&quot; &gt; d")
                || xml.contains("a&lt;b &amp; \"c\" &gt; d"),
            "{xml}"
        );
        assert!(!xml.contains("a<b"), "{xml}");
    }

    #[test]
    fn el_xmp_con_descripcion_es_xml_bien_formado() {
        let xml = build_xmp(&con_descripcion("x < y & z\n\"q\""));
        let mut reader = quick_xml::NsReader::from_str(&xml);
        loop {
            match reader.read_event() {
                Ok(Event::Eof) => break,
                Ok(_) => {}
                Err(e) => panic!("XML mal formado: {e}\n{xml}"),
            }
        }
    }

    // parse_xmp

    #[test]
    fn lee_la_descripcion_lang_alt_x_default() {
        let xml = doc_con(
            r#"<dc:description><rdf:Alt><rdf:li xml:lang="x-default">Hola</rdf:li></rdf:Alt></dc:description>"#,
        );
        assert_eq!(descripcion_de(&xml).as_deref(), Some("Hola"));
    }

    #[test]
    fn prefiere_x_default_aunque_venga_despues_de_otra_lengua() {
        let xml = doc_con(
            r#"<dc:description><rdf:Alt><rdf:li xml:lang="en">Hello</rdf:li><rdf:li xml:lang="x-default">Hola</rdf:li></rdf:Alt></dc:description>"#,
        );
        assert_eq!(descripcion_de(&xml).as_deref(), Some("Hola"));
    }

    #[test]
    fn prefiere_x_default_aunque_venga_antes_de_otra_lengua() {
        let xml = doc_con(
            r#"<dc:description><rdf:Alt><rdf:li xml:lang="x-default">Hola</rdf:li><rdf:li xml:lang="en">Hello</rdf:li></rdf:Alt></dc:description>"#,
        );
        assert_eq!(descripcion_de(&xml).as_deref(), Some("Hola"));
    }

    #[test]
    fn sin_x_default_toma_la_primera_lengua_con_texto() {
        let xml = doc_con(
            r#"<dc:description><rdf:Alt><rdf:li xml:lang="en"> </rdf:li><rdf:li xml:lang="fr">Bonjour</rdf:li><rdf:li xml:lang="en">Hello</rdf:li></rdf:Alt></dc:description>"#,
        );
        assert_eq!(descripcion_de(&xml).as_deref(), Some("Bonjour"));
    }

    #[test]
    fn lee_la_descripcion_en_texto_plano_sin_rdf_alt() {
        let xml = doc_con("<dc:description>  Nota simple  </dc:description>");
        assert_eq!(descripcion_de(&xml).as_deref(), Some("Nota simple"));
    }

    #[test]
    fn una_descripcion_vacia_da_none() {
        assert_eq!(descripcion_de(&doc_con("<dc:description/>")), None);
        assert_eq!(
            descripcion_de(&doc_con("<dc:description>   </dc:description>")),
            None
        );
        assert_eq!(
            descripcion_de(&doc_con(
                r#"<dc:description><rdf:Alt><rdf:li xml:lang="x-default"> </rdf:li></rdf:Alt></dc:description>"#
            )),
            None
        );
    }

    #[test]
    fn un_documento_sin_descripcion_da_none() {
        assert_eq!(parse_xmp(DIGIKAM).description, None);
    }

    #[test]
    fn la_descripcion_resuelve_entidades_y_cdata() {
        let xml = doc_con(
            r#"<dc:description><rdf:Alt><rdf:li xml:lang="x-default">Caf&#233; &amp; t&#233; <![CDATA[<b>]]></rdf:li></rdf:Alt></dc:description>"#,
        );
        assert_eq!(descripcion_de(&xml).as_deref(), Some("Café & té <b>"));
    }

    #[test]
    fn la_descripcion_se_lee_bajo_cualquier_prefijo_ligado_a_la_uri_de_dc() {
        let xml = format!(
            r#"<rdf:RDF xmlns:rdf="{RDF_URI}"><rdf:Description xmlns:d="http://purl.org/dc/elements/1.1/"><d:description><rdf:Alt><rdf:li xml:lang="x-default">Con otro prefijo</rdf:li></rdf:Alt></d:description></rdf:Description></rdf:RDF>"#
        );
        assert_eq!(descripcion_de(&xml).as_deref(), Some("Con otro prefijo"));
    }

    #[test]
    fn un_description_de_otra_uri_no_se_lee_como_descripcion() {
        let xml = format!(
            r#"<rdf:RDF xmlns:rdf="{RDF_URI}"><rdf:Description xmlns:dc="urn:otro"><dc:description><rdf:Alt><rdf:li xml:lang="x-default">Ajena</rdf:li></rdf:Alt></dc:description></rdf:Description></rdf:RDF>"#
        );
        assert_eq!(descripcion_de(&xml), None);
    }

    #[test]
    fn la_descripcion_no_se_mezcla_con_los_tags() {
        let xml = doc_con(
            r#"<dc:description><rdf:Alt><rdf:li xml:lang="x-default">Nota</rdf:li></rdf:Alt></dc:description><dc:subject><rdf:Bag><rdf:li>Playa</rdf:li></rdf:Bag></dc:subject>"#,
        );
        let m = parse_xmp(&xml);
        assert_eq!(m.description.as_deref(), Some("Nota"));
        assert_eq!(m.tags, tags(&["Playa"]));
    }

    // ida y vuelta

    #[test]
    fn armar_y_leer_la_descripcion_devuelve_lo_mismo() {
        for texto in [
            "simple",
            "Cumpleaños de Ñandú 🎂",
            r#"a<b & "c" > d 'e'"#,
            "linea 1\nlinea 2",
        ] {
            let xml = build_xmp(&con_descripcion(texto));
            assert_eq!(descripcion_de(&xml).as_deref(), Some(texto), "{xml}");
        }
    }

    #[test]
    fn la_descripcion_con_tags_y_puntaje_hace_ida_y_vuelta() {
        let m = XmpMetadata {
            rating: Some(4),
            tags: tags(&["a", "b"]),
            capture_date: None,
            description: Some("nota".into()),
            develop: None,
            identity: None,
        };
        assert_eq!(parse_xmp(&build_xmp(&m)), m);
    }

    #[test]
    fn la_descripcion_hace_ida_y_vuelta_por_update_xmp() {
        let xml = update_xmp(
            "",
            &SidecarEdit::Description(Some("Café <con> & leche\nsegunda línea".into())),
        );
        assert_eq!(
            descripcion_de(&xml).as_deref(),
            Some("Café <con> & leche\nsegunda línea"),
            "{xml}"
        );
    }

    #[test]
    fn la_descripcion_hace_ida_y_vuelta_por_disco() {
        let dir = Temporal::nuevo("descripcion-disco");
        let img = dir.imagen("a.jpg");
        write_sidecar(&img, &con_descripcion("en disco & ñ")).unwrap();
        assert_eq!(
            read_sidecar(&img).unwrap().description.as_deref(),
            Some("en disco & ñ")
        );
    }

    // update_xmp con Description: preserva el resto del árbol

    #[test]
    fn editar_la_descripcion_conserva_puntaje_tags_y_jerarquia_de_digikam() {
        let xml = update_xmp(DIGIKAM, &SidecarEdit::Description(Some("Mi nota".into())));
        let m = parse_xmp(&xml);
        assert_eq!(m.description.as_deref(), Some("Mi nota"), "{xml}");
        assert_eq!(m.rating, Some(3), "{xml}");
        assert_eq!(m.tags, tags(&["Playa", "Cumpleaños"]), "{xml}");
        assert!(xml.contains("<rdf:li>Lugares|Playa</rdf:li>"), "{xml}");
        assert!(xml.contains("<?xpacket"), "{xml}");
    }

    #[test]
    fn editar_la_descripcion_conserva_las_caras_y_lo_ajeno() {
        let xml = update_xmp(
            REGIONES,
            &SidecarEdit::Description(Some("Otra nota".into())),
        );
        assert!(xml.contains("mwg-rs:Regions"), "{xml}");
        assert!(xml.contains(r#"mwg-rs:Name="Ana""#), "{xml}");
        let m = parse_xmp(&xml);
        assert_eq!(m.rating, Some(2));
        assert_eq!(m.tags, tags(&["Fiesta"]));
        assert_eq!(m.description.as_deref(), Some("Otra nota"));
    }

    #[test]
    fn reemplazar_la_descripcion_no_deja_la_vieja_ni_la_duplica() {
        let xml = update_xmp(REGIONES, &SidecarEdit::Description(Some("Nueva".into())));
        assert!(!xml.contains("Foto de la fiesta"), "{xml}");
        assert_eq!(cuenta(&xml, "<dc:description"), 1, "{xml}");
        let xml = update_xmp(&xml, &SidecarEdit::Description(Some("Más nueva".into())));
        assert_eq!(cuenta(&xml, "<dc:description"), 1, "{xml}");
        assert_eq!(descripcion_de(&xml).as_deref(), Some("Más nueva"));
    }

    #[test]
    fn agregar_la_descripcion_a_un_documento_sin_ella_no_duplica_el_rdf_alt() {
        let xml = update_xmp(DIGIKAM, &SidecarEdit::Description(Some("Una".into())));
        assert_eq!(cuenta(&xml, "<dc:description"), 1, "{xml}");
        assert_eq!(cuenta(&xml, "<rdf:Alt>"), 1, "{xml}");
    }

    #[test]
    fn quitar_la_descripcion_la_borra_y_conserva_lo_demas() {
        let xml = update_xmp(REGIONES, &SidecarEdit::Description(None));
        assert!(!xml.contains("dc:description"), "{xml}");
        assert!(!xml.contains("Foto de la fiesta"), "{xml}");
        assert!(xml.contains(r#"mwg-rs:Name="Ana""#), "{xml}");
        let m = parse_xmp(&xml);
        assert_eq!(m.description, None);
        assert_eq!(m.rating, Some(2));
        assert_eq!(m.tags, tags(&["Fiesta"]));
    }

    #[test]
    fn una_nota_en_blanco_borra_la_descripcion_y_no_deja_un_dc_description_vacio() {
        let xml = update_xmp(REGIONES, &SidecarEdit::Description(Some("  \n ".into())));
        assert!(!xml.contains("dc:description"), "{xml}");
        assert_eq!(descripcion_de(&xml), None);
    }

    #[test]
    fn quitar_la_descripcion_de_un_documento_que_no_la_tiene_no_inventa_nada() {
        let xml = update_xmp(DIGIKAM, &SidecarEdit::Description(None));
        assert!(!xml.contains("dc:description"), "{xml}");
        assert_eq!(parse_xmp(&xml), parse_xmp(DIGIKAM));
    }

    #[test]
    fn quitar_la_descripcion_alcanza_a_un_segundo_rdf_description() {
        let base = format!(
            r#"<rdf:RDF {NS_PREFIJO}><rdf:Description rdf:about=""/><rdf:Description rdf:about=""><dc:description><rdf:Alt><rdf:li xml:lang="x-default">Huérfana</rdf:li></rdf:Alt></dc:description></rdf:Description></rdf:RDF>"#
        );
        let xml = update_xmp(&base, &SidecarEdit::Description(None));
        assert!(!xml.contains("Huérfana"), "{xml}");
        assert_eq!(descripcion_de(&xml), None, "{xml}");
    }

    #[test]
    fn fijar_la_descripcion_no_deja_la_vieja_en_un_segundo_rdf_description() {
        let base = format!(
            r#"<rdf:RDF {NS_PREFIJO}><rdf:Description rdf:about=""/><rdf:Description rdf:about=""><dc:description><rdf:Alt><rdf:li xml:lang="x-default">Vieja</rdf:li></rdf:Alt></dc:description></rdf:Description></rdf:RDF>"#
        );
        let xml = update_xmp(&base, &SidecarEdit::Description(Some("Nueva".into())));
        assert!(!xml.contains("Vieja"), "{xml}");
        assert_eq!(cuenta(&xml, "<dc:description"), 1, "{xml}");
        assert_eq!(descripcion_de(&xml).as_deref(), Some("Nueva"), "{xml}");
    }

    #[test]
    fn editar_la_descripcion_reemplaza_tambien_la_forma_de_texto_plano() {
        let base = doc_con("<dc:description>Plana</dc:description>");
        let xml = update_xmp(&base, &SidecarEdit::Description(Some("Nueva".into())));
        assert!(!xml.contains("Plana"), "{xml}");
        assert_eq!(descripcion_de(&xml).as_deref(), Some("Nueva"), "{xml}");
    }

    #[test]
    fn editar_la_descripcion_la_escapa() {
        let xml = update_xmp(DIGIKAM, &SidecarEdit::Description(Some("a<b>&c".into())));
        assert!(!xml.contains("a<b>"), "{xml}");
        assert_eq!(descripcion_de(&xml).as_deref(), Some("a<b>&c"), "{xml}");
    }

    #[test]
    fn la_descripcion_inyectada_se_lee_aunque_el_description_ligue_dc_a_otra_uri() {
        let base = format!(
            r#"<rdf:RDF xmlns:rdf="{RDF_URI}"><rdf:Description xmlns:dc="urn:mal" xmlns:o="urn:other"><o:Dato>cara</o:Dato></rdf:Description></rdf:RDF>"#
        );
        let xml = update_xmp(&base, &SidecarEdit::Description(Some("Nota".into())));
        assert_eq!(descripcion_de(&xml).as_deref(), Some("Nota"), "{xml}");
        assert!(xml.contains("<o:Dato>cara</o:Dato>"), "{xml}");
    }

    // editar otros campos conserva la descripción

    #[test]
    fn editar_el_puntaje_conserva_la_descripcion() {
        let xml = update_xmp(REGIONES, &SidecarEdit::Rating(Some(5)));
        let m = parse_xmp(&xml);
        assert_eq!(m.rating, Some(5));
        assert_eq!(m.description.as_deref(), Some("Foto de la fiesta"), "{xml}");
        assert_eq!(cuenta(&xml, "<dc:description"), 1, "{xml}");
    }

    #[test]
    fn editar_las_etiquetas_conserva_la_descripcion() {
        let xml = update_xmp(REGIONES, &SidecarEdit::Tags(tags(&["Mar"])));
        assert_eq!(
            descripcion_de(&xml).as_deref(),
            Some("Foto de la fiesta"),
            "{xml}"
        );
        assert_eq!(cuenta(&xml, "<dc:description"), 1, "{xml}");
    }

    #[test]
    fn quitar_las_etiquetas_conserva_la_descripcion() {
        let xml = update_xmp(REGIONES, &SidecarEdit::Tags(Vec::new()));
        assert_eq!(
            descripcion_de(&xml).as_deref(),
            Some("Foto de la fiesta"),
            "{xml}"
        );
    }

    #[test]
    fn editar_la_fecha_de_captura_conserva_la_descripcion() {
        let xml = update_xmp(
            REGIONES,
            &SidecarEdit::CaptureDate(Some("2024-03-15T10:30:05".into())),
        );
        let m = parse_xmp(&xml);
        assert_eq!(m.capture_date.as_deref(), Some("2024-03-15T10:30:05"));
        assert_eq!(m.description.as_deref(), Some("Foto de la fiesta"), "{xml}");
    }

    #[test]
    fn quitar_el_puntaje_conserva_la_descripcion() {
        let xml = update_xmp(REGIONES, &SidecarEdit::Rating(None));
        assert_eq!(parse_xmp(&xml).rating, None);
        assert_eq!(
            descripcion_de(&xml).as_deref(),
            Some("Foto de la fiesta"),
            "{xml}"
        );
    }

    // camino de reserva: regenerar

    #[test]
    fn un_xml_roto_se_regenera_y_aun_aplica_la_descripcion() {
        let xml = update_xmp(
            "<a><b></a></b>",
            &SidecarEdit::Description(Some("Nota".into())),
        );
        assert_eq!(parse_xmp(&xml), con_descripcion("Nota"), "{xml}");
    }

    #[test]
    fn regenerar_rescata_la_descripcion_al_editar_otro_campo() {
        let roto = format!(
            r#"<rdf:RDF xmlns:rdf="{RDF_URI}" xmlns:dc="http://purl.org/dc/elements/1.1/"><rdf:Description><dc:description><rdf:Alt><rdf:li xml:lang="x-default">Rescatada</rdf:li></rdf:Alt></dc:description></rdf:Descript"#
        );
        let xml = update_xmp(&roto, &SidecarEdit::Tags(tags(&["Mar"])));
        let m = parse_xmp(&xml);
        assert_eq!(m.description.as_deref(), Some("Rescatada"), "{xml}");
        assert_eq!(m.tags, tags(&["Mar"]));
    }

    #[test]
    fn un_xml_roto_con_nota_en_blanco_no_deja_dc_description() {
        let xml = update_xmp(
            "<a><b></a></b>",
            &SidecarEdit::Description(Some(" ".into())),
        );
        assert!(!xml.contains("dc:description"), "{xml}");
    }

    #[test]
    fn sin_sidecar_previo_la_descripcion_crea_uno_nuevo() {
        let xml = update_xmp("", &SidecarEdit::Description(Some("Primera".into())));
        assert_eq!(parse_xmp(&xml), con_descripcion("Primera"));
    }

    // ── vsk:Develop: la edición no destructiva en el sidecar ──────────────────

    fn edicion() -> EditSettings {
        EditSettings {
            rotation: 90,
            straighten: 3.5,
            crop: Some(CropRect {
                left: 0.1,
                top: 0.2,
                right: 0.9,
                bottom: 0.8,
            }),
            brightness: 1.25,
            contrast: 0.75,
            saturation: 1.5,
            ..EditSettings::default()
        }
    }

    fn con_edicion(dev: Option<EditSettings>) -> XmpMetadata {
        XmpMetadata {
            develop: dev,
            ..XmpMetadata::default()
        }
    }

    #[test]
    fn el_xmp_con_edicion_escribe_el_bloque_con_el_namespace_vsk() {
        let xml = build_xmp(&con_edicion(Some(edicion())));
        assert!(xml.contains(&format!(r#"xmlns:vsk="{NS_VSK}""#)), "{xml}");
        assert!(xml.contains("<vsk:Develop "), "{xml}");
        assert!(xml.contains(r#"vsk:rotation="90""#), "{xml}");
        assert!(xml.contains(r#"vsk:straighten="3.5""#), "{xml}");
        assert!(xml.contains(r#"vsk:brightness="1.25""#), "{xml}");
        assert!(xml.contains(r#"vsk:contrast="0.75""#), "{xml}");
        assert!(xml.contains(r#"vsk:saturation="1.5""#), "{xml}");
        assert!(xml.contains(r#"vsk:cropLeft="0.1""#), "{xml}");
        assert!(xml.contains(r#"vsk:cropBottom="0.8""#), "{xml}");
    }

    #[test]
    fn la_edicion_hace_ida_y_vuelta_por_build_y_parse() {
        let m = con_edicion(Some(edicion()));
        assert_eq!(parse_xmp(&build_xmp(&m)).develop, Some(edicion()));
    }

    #[test]
    fn el_bloque_omite_lo_que_esta_en_su_valor_neutro() {
        let dev = EditSettings {
            rotation: 180,
            ..EditSettings::default()
        };
        let xml = build_xmp(&con_edicion(Some(dev)));
        assert!(xml.contains(r#"vsk:rotation="180""#), "{xml}");
        for ausente in ["straighten", "brightness", "contrast", "saturation", "crop"] {
            assert!(
                !xml.contains(&format!("vsk:{ausente}")),
                "{ausente}:\n{xml}"
            );
        }
        assert_eq!(parse_xmp(&xml).develop, Some(dev));
    }

    #[test]
    fn los_ajustes_automaticos_hacen_ida_y_vuelta_por_build_y_parse() {
        let dev = EditSettings {
            auto_exposure: true,
            auto_color: true,
            white_balance: true,
            ..EditSettings::default()
        };
        let xml = build_xmp(&con_edicion(Some(dev)));
        assert!(xml.contains(r#"vsk:autoExposure="true""#), "{xml}");
        assert!(xml.contains(r#"vsk:autoColor="true""#), "{xml}");
        assert!(xml.contains(r#"vsk:whiteBalance="true""#), "{xml}");
        assert_eq!(parse_xmp(&xml).develop, Some(dev));
    }

    #[test]
    fn un_develop_con_solo_auto_color_se_lee_como_tal() {
        let xml = format!(
            r#"<x:xmpmeta xmlns:x="adobe:ns:meta/"><rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#"><rdf:Description xmlns:vsk="{NS_VSK}"><vsk:Develop vsk:autoColor="true"/></rdf:Description></rdf:RDF></x:xmpmeta>"#
        );
        let dev = parse_xmp(&xml).develop.expect("hay edición");
        assert!(dev.auto_color);
        assert!(!dev.auto_exposure && !dev.white_balance);
    }

    #[test]
    fn los_ajustes_automaticos_apagados_no_se_escriben() {
        let dev = EditSettings {
            rotation: 90,
            ..EditSettings::default()
        };
        let xml = build_xmp(&con_edicion(Some(dev)));
        for ausente in ["autoExposure", "autoColor", "whiteBalance"] {
            assert!(!xml.contains(ausente), "{ausente}:\n{xml}");
        }
    }

    #[test]
    fn un_valor_ilegible_de_un_ajuste_automatico_lo_deja_apagado() {
        let xml = format!(
            r#"<x:xmpmeta xmlns:x="adobe:ns:meta/"><rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#"><rdf:Description xmlns:vsk="{NS_VSK}"><vsk:Develop vsk:rotation="90" vsk:autoExposure="quizas" vsk:whiteBalance="true"/></rdf:Description></rdf:RDF></x:xmpmeta>"#
        );
        let dev = parse_xmp(&xml).develop.expect("hay edición");
        assert!(!dev.auto_exposure);
        assert!(dev.white_balance);
    }

    #[test]
    fn una_edicion_identidad_no_escribe_nada_y_se_lee_como_none() {
        let xml = build_xmp(&con_edicion(Some(EditSettings::default())));
        assert!(!xml.contains("<vsk:Develop"), "{xml}");
        assert_eq!(parse_xmp(&xml).develop, None);
        assert_eq!(parse_xmp(&build_xmp(&con_edicion(None))).develop, None);
    }

    #[test]
    fn un_sidecar_sin_edicion_se_lee_con_develop_none() {
        assert_eq!(parse_xmp(DIGIKAM).develop, None);
        assert_eq!(parse_xmp("").develop, None);
    }

    #[test]
    fn parse_normaliza_valores_fuera_de_rango_de_la_edicion() {
        let xml = format!(
            r#"<rdf:RDF xmlns:rdf="{RDF_URI}" xmlns:vsk="{NS_VSK}"><rdf:Description><vsk:Develop vsk:rotation="450" vsk:straighten="99" vsk:brightness="9"/></rdf:Description></rdf:RDF>"#
        );
        let dev = parse_xmp(&xml).develop.expect("hay edición");
        assert_eq!(dev.rotation, 90);
        assert_eq!(dev.straighten, 45.0);
        assert_eq!(dev.brightness, 2.0);
    }

    #[test]
    fn un_valor_ilegible_de_la_edicion_deja_su_campo_en_el_neutro() {
        let xml = format!(
            r#"<rdf:RDF xmlns:rdf="{RDF_URI}" xmlns:vsk="{NS_VSK}"><rdf:Description><vsk:Develop vsk:rotation="girado" vsk:straighten="x" vsk:brightness="y" vsk:contrast="z" vsk:saturation="w" vsk:cropLeft="q" vsk:cropTop="t" vsk:cropRight="r" vsk:cropBottom="b"/></rdf:Description></rdf:RDF>"#
        );
        // Todo ilegible: equivale a no tener edición.
        assert_eq!(parse_xmp(&xml).develop, None);
    }

    #[test]
    fn el_elemento_con_cuerpo_tambien_se_lee() {
        let xml = format!(
            r#"<rdf:RDF xmlns:rdf="{RDF_URI}" xmlns:vsk="{NS_VSK}"><rdf:Description><vsk:Develop vsk:rotation="270"></vsk:Develop></rdf:Description></rdf:RDF>"#
        );
        assert_eq!(parse_xmp(&xml).develop.map(|d| d.rotation), Some(270));
    }

    #[test]
    fn el_primer_develop_gana() {
        let xml = format!(
            r#"<rdf:RDF xmlns:rdf="{RDF_URI}" xmlns:vsk="{NS_VSK}"><rdf:Description><vsk:Develop vsk:rotation="90"/><vsk:Develop vsk:rotation="180"/></rdf:Description></rdf:RDF>"#
        );
        assert_eq!(parse_xmp(&xml).develop.map(|d| d.rotation), Some(90));
    }

    #[test]
    fn un_develop_en_otro_namespace_se_ignora() {
        let xml = format!(
            r#"<rdf:RDF xmlns:rdf="{RDF_URI}" xmlns:vsk="https://otro.example/ns/"><rdf:Description><vsk:Develop vsk:rotation="90"/></rdf:Description></rdf:RDF>"#
        );
        assert_eq!(parse_xmp(&xml).develop, None);
    }

    #[test]
    fn editar_develop_conserva_lo_ajeno_las_etiquetas_y_el_puntaje() {
        let xml = update_xmp(REGIONES, &SidecarEdit::Develop(Some(edicion())));
        assert_conserva_lo_ajeno(&xml);
        let m = parse_xmp(&xml);
        assert_eq!(m.develop, Some(edicion()));
        assert_eq!(m.rating, Some(2));
        assert_eq!(m.tags, tags(&["Fiesta"]));
        assert_eq!(m.description.as_deref(), Some("Foto de la fiesta"));
    }

    #[test]
    fn editar_develop_en_digikam_conserva_la_jerarquia_y_la_fecha() {
        let antes = parse_xmp(DIGIKAM);
        let xml = update_xmp(DIGIKAM, &SidecarEdit::Develop(Some(edicion())));
        assert!(xml.contains("Lugares|Playa"), "{xml}");
        assert!(xml.contains("digiKam"), "{xml}");
        let m = parse_xmp(&xml);
        assert_eq!(m.develop, Some(edicion()));
        assert_eq!(XmpMetadata { develop: None, ..m }, antes);
    }

    #[test]
    fn cambiar_el_puntaje_no_toca_la_edicion() {
        let con = update_xmp(REGIONES, &SidecarEdit::Develop(Some(edicion())));
        let xml = update_xmp(&con, &SidecarEdit::Rating(Some(5)));
        let m = parse_xmp(&xml);
        assert_eq!(m.rating, Some(5));
        assert_eq!(m.develop, Some(edicion()));
    }

    #[test]
    fn editar_develop_dos_veces_reemplaza_y_no_duplica() {
        let uno = update_xmp(REGIONES, &SidecarEdit::Develop(Some(edicion())));
        let otra = EditSettings {
            rotation: 270,
            ..EditSettings::default()
        };
        let dos = update_xmp(&uno, &SidecarEdit::Develop(Some(otra)));
        assert_eq!(dos.matches("<vsk:Develop").count(), 1, "{dos}");
        assert_eq!(parse_xmp(&dos).develop, Some(otra));
        assert_conserva_lo_ajeno(&dos);
    }

    #[test]
    fn develop_none_o_identidad_quita_la_edicion_y_conserva_el_resto() {
        let con = update_xmp(REGIONES, &SidecarEdit::Develop(Some(edicion())));
        for quitar in [
            SidecarEdit::Develop(None),
            SidecarEdit::Develop(Some(EditSettings::default())),
        ] {
            let xml = update_xmp(&con, &quitar);
            assert!(!xml.contains("<vsk:Develop"), "{xml}");
            assert_eq!(parse_xmp(&xml).develop, None);
            assert_conserva_lo_ajeno(&xml);
            assert_eq!(parse_xmp(&xml).rating, Some(2));
        }
    }

    #[test]
    fn develop_sobre_un_sidecar_nuevo_lo_crea() {
        let xml = update_xmp("", &SidecarEdit::Develop(Some(edicion())));
        assert_eq!(parse_xmp(&xml).develop, Some(edicion()));
    }

    #[test]
    fn regenerar_con_develop_rescata_el_resto_de_un_xml_roto() {
        let roto = format!(
            r#"<rdf:RDF xmlns:rdf="{RDF_URI}" xmlns:dc="http://purl.org/dc/elements/1.1/"><rdf:Description><dc:description><rdf:Alt><rdf:li xml:lang="x-default">Rescatada</rdf:li></rdf:Alt></dc:description></rdf:Descript"#
        );
        let xml = update_xmp(&roto, &SidecarEdit::Develop(Some(edicion())));
        let m = parse_xmp(&xml);
        assert_eq!(m.develop, Some(edicion()));
        assert_eq!(m.description.as_deref(), Some("Rescatada"));
    }

    #[test]
    fn regenerar_develop_identidad_o_none_no_escribe_el_bloque() {
        let con = build_xmp(&con_edicion(Some(edicion())));
        // Rompe el XML para forzar el camino de regeneración.
        let roto = format!("{con}<a><b></a></b>");
        for quitar in [
            SidecarEdit::Develop(None),
            SidecarEdit::Develop(Some(EditSettings::default())),
        ] {
            let xml = update_xmp(&roto, &quitar);
            assert!(!xml.contains("<vsk:Develop"), "{xml}");
        }
    }

    #[test]
    fn la_edicion_sobrevive_al_disco() {
        let t = Temporal::nuevo("develop");
        let img = t.imagen("foto.jpg");
        write_sidecar(&img, &con_edicion(Some(edicion()))).unwrap();
        assert_eq!(read_sidecar(&img).and_then(|m| m.develop), Some(edicion()));
    }

    // ── Identidad del archivo (#112): vsk:FileId, sidecar_belongs, lectura con dueño ──

    fn id(mtime: i64, size: i64) -> FileIdentity {
        FileIdentity { mtime, size }
    }

    #[test]
    fn la_identidad_del_archivo_viaja_en_el_sidecar_y_se_recupera() {
        let m = XmpMetadata {
            rating: Some(4),
            identity: Some(id(1_700_000_000_123_456_789, 2048)),
            ..XmpMetadata::default()
        };

        let xml = build_xmp(&m);

        assert!(xml.contains("vsk:FileId"), "{xml}");
        assert_eq!(
            parse_xmp(&xml).identity,
            Some(id(1_700_000_000_123_456_789, 2048))
        );
        assert_eq!(parse_xmp(&xml).rating, Some(4));
    }

    #[test]
    fn la_identidad_con_mtime_negativo_hace_ida_y_vuelta() {
        let m = XmpMetadata {
            identity: Some(id(-5_000_000_000, 7)),
            ..XmpMetadata::default()
        };
        assert_eq!(
            parse_xmp(&build_xmp(&m)).identity,
            Some(id(-5_000_000_000, 7))
        );
    }

    #[test]
    fn un_sidecar_sin_identidad_no_la_inventa() {
        let xml = build_xmp(&meta(Some(2), &["Mar"]));
        assert!(!xml.contains("FileId"), "{xml}");
        assert_eq!(parse_xmp(&xml).identity, None);
        assert_eq!(parse_xmp(DIGIKAM).identity, None);
    }

    #[test]
    fn una_identidad_incompleta_o_con_basura_se_trata_como_sin_identidad() {
        let con = |attrs: &str| {
            format!(
                r#"<rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#" xmlns:vsk="{NS_VSK}"><rdf:Description><vsk:FileId {attrs}/></rdf:Description></rdf:RDF>"#
            )
        };
        // Sólo mtime (falta size): no es una identidad usable.
        assert_eq!(parse_xmp(&con(r#"vsk:mtime="10""#)).identity, None);
        // Sólo size.
        assert_eq!(parse_xmp(&con(r#"vsk:size="10""#)).identity, None);
        // Basura en un valor.
        assert_eq!(
            parse_xmp(&con(r#"vsk:mtime="x" vsk:size="10""#)).identity,
            None
        );
        // Completa: sí.
        assert_eq!(
            parse_xmp(&con(r#"vsk:mtime="10" vsk:size="20""#)).identity,
            Some(id(10, 20))
        );
    }

    #[test]
    fn sidecar_belongs_cubre_la_tabla_de_verdad() {
        let a = Some(id(1, 1));
        let b = Some(id(2, 1));
        let c = Some(id(1, 2));
        // Legacy (sin identidad grabada): pertenece, haya o no identidad actual.
        assert!(sidecar_belongs(None, None));
        assert!(sidecar_belongs(None, a));
        // Sin identidad actual (el stat falló): se conserva.
        assert!(sidecar_belongs(a, None));
        // Iguales: pertenece.
        assert!(sidecar_belongs(a, a));
        // Distintas en mtime o en tamaño: ajeno.
        assert!(!sidecar_belongs(a, b));
        assert!(!sidecar_belongs(a, c));
    }

    #[test]
    fn update_xmp_stamped_reemplaza_la_identidad_vieja_y_conserva_lo_ajeno() {
        let con_vieja = update_xmp_stamped(DIGIKAM, &SidecarEdit::Rating(Some(1)), id(1, 1));
        assert_eq!(parse_xmp(&con_vieja).identity, Some(id(1, 1)));

        let xml = update_xmp_stamped(&con_vieja, &SidecarEdit::Rating(Some(2)), id(9, 9));

        let m = parse_xmp(&xml);
        assert_eq!(m.identity, Some(id(9, 9)));
        assert_eq!(
            xml.matches("vsk:FileId").count(),
            1,
            "quedó duplicada:\n{xml}"
        );
        assert_eq!(m.rating, Some(2));
        assert_eq!(m.tags, tags(&["Playa", "Cumpleaños"]));
        assert!(xml.contains("Lugares|Playa"), "se perdió lo ajeno:\n{xml}");
        assert!(xml.contains("digiKam"), "se perdió el namespace ajeno");
    }

    #[test]
    fn update_xmp_stamped_estampa_aunque_la_edicion_no_cambie_nada_mas() {
        // Un documento vacío y un documento de digiKam sin identidad reciben la actual.
        assert_eq!(
            parse_xmp(&update_xmp_stamped(
                "",
                &SidecarEdit::Rating(Some(5)),
                id(3, 4)
            ))
            .identity,
            Some(id(3, 4))
        );
        assert_eq!(
            parse_xmp(&update_xmp_stamped(
                DIGIKAM,
                &SidecarEdit::Tags(tags(&["X"])),
                id(3, 4)
            ))
            .identity,
            Some(id(3, 4))
        );
    }

    #[test]
    fn update_xmp_sin_identidad_no_toca_la_que_ya_tenia() {
        let estampado = update_xmp_stamped("", &SidecarEdit::Rating(Some(1)), id(5, 6));
        let xml = update_xmp(&estampado, &SidecarEdit::Rating(Some(2)));
        assert_eq!(parse_xmp(&xml).identity, Some(id(5, 6)));
    }

    #[test]
    fn la_identidad_de_un_archivo_cambia_al_reescribirlo_con_otro_tamano() {
        let dir = Temporal::nuevo("identidad-de");
        let img = dir.imagen("a.jpg");
        assert_eq!(
            FileIdentity::of(&img),
            None,
            "un archivo ausente no tiene identidad"
        );

        std::fs::write(&img, b"uno").unwrap();
        let antes = FileIdentity::of(&img).unwrap();
        assert_eq!(antes.size, 3);

        std::fs::write(&img, b"dos mas largo").unwrap();
        let despues = FileIdentity::of(&img).unwrap();
        assert_ne!(antes, despues);
    }

    #[test]
    fn read_sidecar_owned_distingue_ausente_propio_ajeno_y_viejo() {
        let dir = Temporal::nuevo("owned");
        let img = dir.imagen("a.jpg");
        std::fs::write(&img, b"contenido").unwrap();
        let actual = FileIdentity::of(&img);

        // Sin sidecar.
        assert_eq!(
            read_sidecar_owned(&img, actual).unwrap(),
            SidecarRead::Absent
        );

        // Identidad igual: propio.
        let propio = XmpMetadata {
            rating: Some(3),
            identity: actual,
            ..XmpMetadata::default()
        };
        write_sidecar(&img, &propio).unwrap();
        assert!(matches!(
            read_sidecar_owned(&img, actual).unwrap(),
            SidecarRead::Owned(m) if m.rating == Some(3)
        ));
        assert!(matches!(
            read_sidecar_owned_now(&img).unwrap(),
            SidecarRead::Owned(_)
        ));

        // Identidad distinta: ajeno (y se devuelve su contenido, no se pierde).
        let ajeno = XmpMetadata {
            rating: Some(5),
            identity: Some(id(1, 1)),
            ..XmpMetadata::default()
        };
        write_sidecar(&img, &ajeno).unwrap();
        assert!(matches!(
            read_sidecar_owned(&img, actual).unwrap(),
            SidecarRead::Foreign(m) if m.rating == Some(5)
        ));
        assert!(matches!(
            read_sidecar_owned_now(&img).unwrap(),
            SidecarRead::Foreign(_)
        ));

        // Viejo, sin identidad: propio (migración).
        write_sidecar(&img, &meta(Some(2), &[])).unwrap();
        assert!(matches!(
            read_sidecar_owned(&img, actual).unwrap(),
            SidecarRead::Owned(m) if m.rating == Some(2) && m.identity.is_none()
        ));
    }
}
