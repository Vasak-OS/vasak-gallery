//! Una sola ventana, y la imagen que se abre «con» la galería.
//!
//! Dos cosas viven acá, las dos atadas a reabrir la aplicación con la copia ya
//! corriendo:
//!
//! 1. **Traer al frente** la ventana viva en vez de levantar un segundo backend
//!    con otro WebKit de ~150 MB (la iniciativa Vasak-OS/.github#60). En Wayland
//!    un cliente no puede traerse solo adelante, así que se le pide al escritorio
//!    por D-Bus (`PresentApp`), igual que `vasak-text` y `vasak-settings`.
//! 2. **Rutear la imagen del argumento.** El `.desktop` registra la galería como
//!    handler de imágenes (`Exec={{exec}} %U`); cuando se abre una «con» la
//!    galería ya corriendo, la ruta se le pasa a la ventana viva para que la
//!    muestre en el visor «abrir con», en vez de descartarla. En frío la imagen
//!    del argumento espera en [`ImagenPendiente`] hasta que el visor monta y la
//!    pide.
//!
//! El módulo está excluido de la cobertura en el `app.yml` compartido (es glue
//! de ventana y D-Bus, difícil de ejercitar sin un escritorio), pero el núcleo
//! sí se prueba: los resolvedores [`ruta_desde_argumento`], [`primera_imagen`] y
//! [`es_imagen`] son funciones puras, sin ventana ni bus.

use std::path::{Path, PathBuf};
use std::sync::Mutex;

use tauri::{Emitter, Manager};

/// Con qué nombre se le pide al escritorio traer la ventana al frente.
const APP_ID: &str = "vasak-gallery";

/// El evento con el que se le pide a la ventana viva que muestre una imagen
/// recién abierta «con» la galería. El visor lo escucha.
pub const OPEN_IMAGE_EVENT: &str = "abrir-imagen";

/// Las extensiones de imagen que la galería rutea al visor «abrir con».
///
/// Son exactamente las que el `.desktop` declara en `MimeType` (los tipos para
/// los que un gestor de archivos ofrece la galería): así sólo se intenta mostrar
/// lo que de verdad llega por ese camino. En minúscula y sin el punto; se
/// comparan contra [`Path::extension`]. Los formatos que WebKit no decodifica
/// (HEIC/AVIF/RAW) no están acá: no los anuncia el `.desktop`, y sin índice no
/// hay miniatura a la que caer, así que el visor los mostraría rotos. Un archivo
/// que no se pueda dibujar igual cae con gracia al estado «abrir con el sistema»
/// (decisión 2: lo no soportado se muestra, nunca roto).
const IMAGE_EXTENSIONS: &[&str] = &["png", "jpg", "jpeg", "gif", "webp", "bmp", "tif", "tiff"];

/// `true` si la ruta tiene una extensión de imagen que el visor «abrir con»
/// acepta. La comparación ignora mayúsculas (`.JPG` cuenta).
pub fn es_imagen(ruta: &Path) -> bool {
    ruta.extension()
        .and_then(std::ffi::OsStr::to_str)
        .map(|ext| IMAGE_EXTENSIONS.contains(&ext.to_ascii_lowercase().as_str()))
        .unwrap_or(false)
}

/// Decodifica las secuencias `%XX` de una URI, byte a byte.
///
/// Una secuencia mal formada (`%` sin dos dígitos hexadecimales detrás) se deja
/// tal cual: vale más una ruta con un `%` literal que perder el carácter. Los
/// bytes decodificados se reensamblan como UTF-8 con reemplazo, porque un nombre
/// de archivo es una ruta, no texto garantizado.
fn percent_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out: Vec<u8> = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let (Some(hi), Some(lo)) = (hex_val(bytes[i + 1]), hex_val(bytes[i + 2])) {
                out.push(hi * 16 + lo);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// El valor de un dígito hexadecimal (`0`–`9`, `a`–`f`, `A`–`F`), o `None`.
fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

/// La ruta en disco a partir de un argumento de la línea de comandos.
///
/// Un gestor de archivos pasa la imagen como URI `file://` y codifica los
/// espacios y los acentos con `%XX`; una terminal pasa la ruta pelada, tal cual.
/// Por eso el `%` se decodifica **sólo** cuando el argumento es una URI: un
/// `%20` tipeado a mano en una ruta es parte del nombre, no un espacio. Una ruta
/// relativa se resuelve contra el directorio del proceso que la pasó (`cwd`), no
/// contra el de la galería viva, que puede ser otro; una absoluta queda igual.
pub fn ruta_desde_argumento(arg: &str, cwd: &Path) -> PathBuf {
    let crudo = if let Some(resto) = arg.strip_prefix("file://localhost") {
        percent_decode(resto)
    } else if let Some(resto) = arg.strip_prefix("file://") {
        percent_decode(resto)
    } else {
        arg.to_string()
    };
    let ruta = PathBuf::from(crudo);
    if ruta.is_absolute() {
        ruta
    } else {
        cwd.join(ruta)
    }
}

/// La primera imagen mostrable entre los argumentos: la primera ruta que resuelve
/// a un archivo existente con extensión de imagen. `None` si no hay ninguna (por
/// ejemplo, al abrir la galería sin argumentos, o con una ruta que no existe).
///
/// Quien llama descarta `argv[0]` (el propio ejecutable): acá sólo se mira la
/// lista de argumentos de verdad.
pub fn primera_imagen<I>(args: I, cwd: &Path) -> Option<PathBuf>
where
    I: IntoIterator<Item = String>,
{
    args.into_iter()
        .map(|arg| ruta_desde_argumento(&arg, cwd))
        .find(|ruta| es_imagen(ruta) && ruta.is_file())
}

/// La imagen que se pasó al arrancar la galería (`vasak-gallery foto.png`, o
/// «abrir con» desde el gestor con la app cerrada), si la hay y existe. Se
/// descarta `argv[0]`, que es el propio ejecutable, y se resuelve contra el
/// directorio actual del proceso.
pub fn imagen_de_arranque() -> Option<PathBuf> {
    let cwd = std::env::current_dir().ok()?;
    primera_imagen(std::env::args().skip(1), &cwd)
}

/// La imagen que todavía falta mostrar.
///
/// Guarda la imagen del arranque en frío hasta que el visor monta y la toma: en
/// ese momento el webview recién se está armando y no puede escuchar un evento,
/// así que la deja pedida acá. El visor la toma **una sola vez** (queda en
/// `None`), para que un re-render no reabra la misma imagen.
#[derive(Default)]
pub struct ImagenPendiente(pub Mutex<Option<String>>);

/// El estado inicial de [`ImagenPendiente`], sembrado con la imagen de arranque
/// (si la hubo), para que el visor la muestre apenas monta.
pub fn estado_inicial() -> ImagenPendiente {
    let inicial = imagen_de_arranque().map(|ruta| ruta.to_string_lossy().into_owned());
    ImagenPendiente(Mutex::new(inicial))
}

/// El visor pide la imagen pendiente al montar y la **toma** (la deja en `None`).
/// Devuelve `None` si no hay ninguna.
#[tauri::command]
pub fn tomar_imagen_pendiente(estado: tauri::State<'_, ImagenPendiente>) -> Option<String> {
    estado.0.lock().ok().and_then(|mut guardia| guardia.take())
}

/// Qué se hace cuando se reabre la galería con la app ya corriendo.
///
/// Siempre se trae la ventana al frente (lo que ya hacía #108). Además, si la
/// segunda invocación trae una imagen, se la muestra en la ventana viva: se
/// emite [`OPEN_IMAGE_EVENT`] —el webview ya está montado y escuchando— y se
/// guarda como pendiente, por si el evento se adelantara a que el oyente esté
/// listo. `argv` y `cwd` son los del **segundo** proceso, no los de la galería
/// viva: las rutas relativas se resuelven contra ese `cwd`.
pub fn al_reabrir<R: tauri::Runtime>(app: &tauri::AppHandle<R>, argv: Vec<String>, cwd: String) {
    let Some(window) = app.get_webview_window("main") else {
        return;
    };
    let _ = window.unminimize();
    let _ = window.show();
    let _ = window.set_focus();
    tauri::async_runtime::spawn(bring_to_front());

    if let Some(ruta) = primera_imagen(argv.into_iter().skip(1), &PathBuf::from(cwd)) {
        let ruta = ruta.to_string_lossy().into_owned();
        if let Ok(mut pendiente) = app.state::<ImagenPendiente>().0.lock() {
            *pendiente = Some(ruta.clone());
        }
        let _ = window.emit(OPEN_IMAGE_EVENT, ruta);
    }
}

/// Le pide al escritorio que ponga esta ventana adelante.
///
/// En Wayland un cliente **no puede** traerse solo al frente: el protocolo no lo
/// permite, y `set_focus` no hace nada. Sin esto, reabrir la galería con la app
/// ya abierta deja la ventana detrás de la que tenga el foco y parece que no
/// pasó nada. Es el mismo mensaje que usan `vasak-text` y `vasak-settings`.
async fn bring_to_front() {
    let connection = match zbus::Connection::session().await {
        Ok(c) => c,
        Err(e) => {
            eprintln!("[vasak-gallery] sin bus de sesión para pedir el frente: {e}");
            return;
        }
    };

    match present_app_message() {
        Ok(message) => {
            if let Err(e) = connection.send(&message).await {
                eprintln!("[vasak-gallery] no se pudo pedir traer la ventana al frente: {e}");
            }
        }
        Err(e) => eprintln!("[vasak-gallery] no se pudo armar el pedido de traer al frente: {e}"),
    }
}

/// El pedido `PresentApp` al escritorio, sin mandarlo: separado para poder
/// probar que va sin esperar respuesta y sin arrancar el escritorio.
fn present_app_message() -> zbus::Result<zbus::message::Message> {
    zbus::message::Message::method_call("/org/vasak/os/Desktop", "PresentApp")
        .and_then(|b| b.destination("org.vasak.os.Desktop"))
        .and_then(|b| b.interface("org.vasak.os.Desktop"))
        .and_then(|b| b.with_flags(zbus::message::Flags::NoReplyExpected))
        // Y sin arrancar el escritorio si no está: reabrir la galería no tiene
        // por qué encenderlo. `NoReplyExpected` no evita esa activación, hace
        // falta decirlo aparte.
        .and_then(|b| b.with_flags(zbus::message::Flags::NoAutoStart))
        .and_then(|b| b.build(&(APP_ID,)))
}

#[cfg(test)]
mod tests {
    use super::{es_imagen, present_app_message, primera_imagen, ruta_desde_argumento, APP_ID};
    use std::path::{Path, PathBuf};
    use zbus::message::Flags;

    /// Un directorio temporal propio de cada prueba, que se borra al soltarlo.
    struct Carpeta(PathBuf);

    impl Carpeta {
        fn nueva(nombre: &str) -> Self {
            let ruta = std::env::temp_dir().join(format!(
                "vasak-gallery-ruteo-{}-{}",
                std::process::id(),
                nombre
            ));
            let _ = std::fs::remove_dir_all(&ruta);
            std::fs::create_dir_all(&ruta).expect("se crea la carpeta");
            Carpeta(ruta)
        }

        fn archivo(&self, nombre: &str) -> PathBuf {
            let ruta = self.0.join(nombre);
            std::fs::write(&ruta, b"x").expect("se crea el archivo");
            ruta
        }
    }

    impl Drop for Carpeta {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn texto(ruta: &Path) -> String {
        ruta.to_string_lossy().into_owned()
    }

    #[test]
    fn las_extensiones_de_imagen_anunciadas_se_reconocen() {
        for ext in ["png", "jpg", "jpeg", "gif", "webp", "bmp", "tif", "tiff"] {
            assert!(es_imagen(Path::new(&format!("/a/foto.{ext}"))), "{ext}");
        }
    }

    #[test]
    fn la_extension_de_imagen_ignora_mayusculas() {
        assert!(es_imagen(Path::new("/a/FOTO.JPG")));
        assert!(es_imagen(Path::new("/a/foto.PnG")));
    }

    #[test]
    fn lo_que_no_es_imagen_no_se_acepta() {
        for ruta in [
            "/a/nota.txt",
            "/a/video.mp4",
            "/a/foto.heic",
            "/a/sinextension",
        ] {
            assert!(!es_imagen(Path::new(ruta)), "{ruta}");
        }
    }

    #[test]
    fn una_uri_file_triple_barra_pierde_el_prefijo() {
        let cwd = Path::new("/cwd");
        assert_eq!(
            ruta_desde_argumento("file:///home/u/a.png", cwd),
            PathBuf::from("/home/u/a.png")
        );
    }

    #[test]
    fn una_uri_file_localhost_pierde_el_prefijo() {
        let cwd = Path::new("/cwd");
        assert_eq!(
            ruta_desde_argumento("file://localhost/home/u/a.png", cwd),
            PathBuf::from("/home/u/a.png")
        );
    }

    #[test]
    fn una_uri_file_se_decodifica_por_ciento() {
        let cwd = Path::new("/cwd");
        assert_eq!(
            ruta_desde_argumento("file:///home/u/a%20b.png", cwd),
            PathBuf::from("/home/u/a b.png")
        );
        assert_eq!(
            ruta_desde_argumento("file://localhost/home/u/a%20b.png", cwd),
            PathBuf::from("/home/u/a b.png")
        );
    }

    #[test]
    fn una_ruta_pelada_no_se_decodifica() {
        let cwd = Path::new("/cwd");
        assert_eq!(
            ruta_desde_argumento("/home/u/a%20b.png", cwd),
            PathBuf::from("/home/u/a%20b.png")
        );
    }

    #[test]
    fn una_ruta_relativa_se_resuelve_contra_el_cwd() {
        assert_eq!(
            ruta_desde_argumento("fotos/a.png", Path::new("/cwd")),
            PathBuf::from("/cwd/fotos/a.png")
        );
    }

    #[test]
    fn una_ruta_absoluta_no_se_toca_con_el_cwd() {
        assert_eq!(
            ruta_desde_argumento("/home/u/a.png", Path::new("/cwd")),
            PathBuf::from("/home/u/a.png")
        );
    }

    #[test]
    fn la_primera_imagen_existente_se_devuelve() {
        let dir = Carpeta::nueva("existente");
        let foto = dir.archivo("foto.png");
        assert_eq!(primera_imagen(vec![texto(&foto)], &dir.0), Some(foto));
    }

    #[test]
    fn un_argumento_que_no_existe_se_ignora_aunque_parezca_imagen() {
        let dir = Carpeta::nueva("inexistente");
        let real = dir.archivo("real.jpg");
        let args = vec![texto(&dir.0.join("fantasma.png")), texto(&real)];
        assert_eq!(primera_imagen(args, &dir.0), Some(real));
        assert_eq!(
            primera_imagen(vec![texto(&dir.0.join("fantasma.png"))], &dir.0),
            None
        );
    }

    #[test]
    fn un_archivo_existente_que_no_es_imagen_se_ignora() {
        let dir = Carpeta::nueva("noimagen");
        let nota = dir.archivo("nota.txt");
        let foto = dir.archivo("foto.webp");
        assert_eq!(primera_imagen(vec![texto(&nota)], &dir.0), None);
        assert_eq!(
            primera_imagen(vec![texto(&nota), texto(&foto)], &dir.0),
            Some(foto)
        );
    }

    #[test]
    fn se_respeta_el_orden_de_los_argumentos() {
        let dir = Carpeta::nueva("orden");
        let primera = dir.archivo("a.png");
        let segunda = dir.archivo("b.png");
        assert_eq!(
            primera_imagen(vec![texto(&primera), texto(&segunda)], &dir.0),
            Some(primera.clone())
        );
        assert_eq!(
            primera_imagen(vec![texto(&segunda), texto(&primera)], &dir.0),
            Some(segunda)
        );
    }

    #[test]
    fn una_imagen_relativa_se_busca_en_el_cwd_del_segundo_proceso() {
        let dir = Carpeta::nueva("relativa");
        let foto = dir.archivo("rel.gif");
        assert_eq!(
            primera_imagen(vec!["rel.gif".to_string()], &dir.0),
            Some(foto)
        );
    }

    #[test]
    fn una_uri_file_con_espacios_llega_a_la_imagen_real() {
        let dir = Carpeta::nueva("uri");
        let foto = dir.archivo("con espacio.png");
        let uri = format!(
            "file://{}",
            texto(&dir.0).to_string() + "/con%20espacio.png"
        );
        assert_eq!(primera_imagen(vec![uri], Path::new("/otro")), Some(foto));
    }

    #[test]
    fn sin_argumentos_no_hay_imagen() {
        assert_eq!(
            primera_imagen(Vec::<String>::new(), Path::new("/cwd")),
            None
        );
    }

    #[test]
    fn el_pedido_al_frente_va_al_escritorio_sin_respuesta_ni_arranque() {
        let message = present_app_message().expect("el pedido se arma");
        let header = message.header();
        assert_eq!(
            header.destination().map(|d| d.as_str()),
            Some("org.vasak.os.Desktop")
        );
        assert_eq!(
            header.interface().map(|i| i.as_str()),
            Some("org.vasak.os.Desktop")
        );
        assert_eq!(header.member().map(|m| m.as_str()), Some("PresentApp"));
        assert_eq!(
            header.path().map(|p| p.as_str()),
            Some("/org/vasak/os/Desktop")
        );
        let flags = header.primary().flags();
        assert!(flags.contains(Flags::NoReplyExpected));
        assert!(flags.contains(Flags::NoAutoStart));
        let (id,): (String,) = message.body().deserialize().expect("cuerpo (s)");
        assert_eq!(id, APP_ID);
        assert_eq!(id, "vasak-gallery");
    }
}
