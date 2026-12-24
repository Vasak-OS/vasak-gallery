use std::path::PathBuf;

use tauri::Manager;

/// Con qué nombre se le pide al escritorio traer la ventana al frente.
const APP_ID: &str = "vasak-gallery";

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

/// Where the translations live.
///
/// The i18n plugin only probes paths relative to the executable and the working
/// directory, and none of those exist once the binary is installed in /usr/bin —
/// which would leave a packaged build showing raw translation keys. Resolving it
/// here and passing it explicitly covers both the dev tree and the installed
/// location.
fn locales_dir() -> Option<String> {
    let candidates = [
        PathBuf::from("locales"),
        PathBuf::from("src-tauri/locales"),
        PathBuf::from("/usr/share/vasak-gallery/locales"),
    ];

    candidates
        .into_iter()
        .find(|path| path.is_dir())
        .map(|path| path.to_string_lossy().into_owned())
}

/// El idioma de arranque a partir de la cadena de locale de la sesión.
///
/// Se toma la primera variable que traiga algo *de verdad*: una variable
/// definida pero vacía no dice nada del idioma de nadie. Con `LC_ALL=""` y
/// `LANG=en_US.UTF-8` —lo que deja más de un entorno de escritorio y más de un
/// lanzador— antes ganaba la vacía, y la galería abría en español a alguien que
/// tiene la sesión en inglés.
///
/// Si ninguna dice nada, se cae a español, que es con lo que salió la interfaz
/// antes de ser traducible.
fn language_from_locales(candidates: &[Option<&str>]) -> String {
    let raw = candidates
        .iter()
        .flatten()
        .map(|value| value.trim())
        .find(|value| !value.is_empty())
        .unwrap_or("");

    match raw.split(['_', '.', '@']).next().unwrap_or("") {
        "en" => "en".to_string(),
        _ => "es".to_string(),
    }
}

/// Picks the startup language from the session locale, falling back to Spanish,
/// which is what the UI shipped with before it was translatable.
fn default_locale() -> String {
    let lc_all = std::env::var("LC_ALL").ok();
    let lc_messages = std::env::var("LC_MESSAGES").ok();
    let lang = std::env::var("LANG").ok();

    language_from_locales(&[lc_all.as_deref(), lc_messages.as_deref(), lang.as_deref()])
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    // Inicializar logger
    env_logger::builder()
        .filter_level(log::LevelFilter::Info)
        .try_init()
        .ok();

    tauri::Builder::default()
        .plugin(tauri_plugin_shell::init())
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_config_manager::init())
        .plugin(tauri_plugin_i18n_vsk::init_with_path(
            Some(default_locale()),
            locales_dir(),
        ))
        .plugin(tauri_plugin_vicons::init())
        // El diario del sistema, con el nombre de esta aplicación. Va **primero**
        // de todos los plugins: instala el gancho de pánico, y un pánico mientras
        // arranca otro plugin es de los más probables y de los que menos rastro
        // dejan — sin esto sólo queda un volcado de núcleo sin símbolos.
        .plugin(tauri_plugin_vsk_journal::init())
        // Una sola ventana. Reabrir la galería con la app ya corriendo —el
        // doble clic en el lanzador, o «abrir con» desde el gestor de
        // archivos— trae al frente la ventana que ya está en vez de levantar un
        // segundo backend de Rust con otro WebKit de ~150 MB al lado. Va
        // después del diario aunque el plugin sugiera registrarlo primero: lo
        // que se gana adelantándolo —que el segundo proceso salga unos
        // milisegundos antes— no compensa perder el rastro de un pánico ahí.
        .plugin(tauri_plugin_single_instance::init(|app, _argv, _cwd| {
            // La segunda invocación sólo trae la ventana al frente y sale. No
            // rutea la imagen del argumento: la galería todavía no tiene un
            // visor de «abrir con» una ruta suelta (el Lightbox trabaja sobre
            // ítems del índice), así que ese visor queda para un cambio aparte
            // dentro de la iniciativa Vasak-OS/.github#60.
            let Some(window) = app.get_webview_window("main") else {
                return;
            };
            let _ = window.unminimize();
            let _ = window.show();
            let _ = window.set_focus();
            tauri::async_runtime::spawn(bring_to_front());
        }))
        .plugin(tauri_plugin_vsk_contextual_menu::init())
        .invoke_handler(tauri::generate_handler![
            crate::indexer::commands::scan_media,
            crate::indexer::commands::import_media,
            crate::indexer::commands::search_media,
            crate::indexer::commands::list_folders,
            crate::indexer::commands::search_suggestions,
            crate::indexer::commands::set_rating,
            crate::indexer::commands::set_tags,
            crate::indexer::commands::set_description,
            crate::indexer::commands::get_edits,
            crate::indexer::commands::set_edits,
            crate::indexer::commands::render_edited_preview,
            crate::indexer::commands::list_tags,
            crate::indexer::commands::rename_tag,
            crate::indexer::commands::delete_tag,
            crate::indexer::commands::create_album,
            crate::indexer::commands::rename_album,
            crate::indexer::commands::delete_album,
            crate::indexer::commands::list_albums,
            crate::indexer::commands::add_to_album,
            crate::indexer::commands::remove_from_album,
            crate::indexer::commands::album_items,
            crate::indexer::commands::set_capture_date,
            crate::indexer::commands::shift_capture_dates,
            crate::indexer::commands::find_duplicate_groups,
            crate::indexer::commands::geolocated_media,
            crate::indexer::commands::photo_metadata,
            crate::indexer::commands::delete_to_trash,
            crate::indexer::commands::delete_many_to_trash,
            crate::indexer::commands::clear_cache,
            crate::indexer::commands::export_selection,
            crate::clipboard::clipboard_copy_text,
            crate::clipboard::clipboard_copy_image,
            crate::commands::webkit::tune_webview,
        ])
        .run(tauri::generate_context!())
        .expect("error while running tauri application");
}

pub mod clipboard;
pub mod commands;
pub mod export;
pub mod indexer;

#[cfg(test)]
mod tests {
    use super::{language_from_locales, present_app_message, APP_ID};
    use zbus::message::Flags;

    #[test]
    fn la_primera_variable_con_contenido_manda() {
        assert_eq!(
            language_from_locales(&[Some("en_US.UTF-8"), Some("es_AR.UTF-8"), None]),
            "en"
        );
    }

    /// El caso que motivó el arreglo: `LC_ALL=""` no significa «español», sólo
    /// que esa variable no dice nada. La sesión está en inglés y así tiene que
    /// abrir la galería.
    #[test]
    fn una_variable_vacia_no_decide_el_idioma() {
        assert_eq!(
            language_from_locales(&[Some(""), None, Some("en_US.UTF-8")]),
            "en"
        );
        assert_eq!(
            language_from_locales(&[Some("   "), Some(""), Some("en_GB")]),
            "en"
        );
    }

    #[test]
    fn sin_ninguna_variable_util_se_abre_en_espanol() {
        assert_eq!(language_from_locales(&[None, None, None]), "es");
        assert_eq!(language_from_locales(&[Some(""), Some(""), Some("")]), "es");
    }

    #[test]
    fn un_idioma_que_no_esta_traducido_cae_a_espanol() {
        assert_eq!(language_from_locales(&[Some("pt_BR.UTF-8")]), "es");
        assert_eq!(language_from_locales(&[Some("C")]), "es");
    }

    #[test]
    fn se_admiten_las_formas_en_que_se_escribe_un_locale() {
        for locale in ["en", "en_US", "en_US.UTF-8", "en@piglatin"] {
            assert_eq!(language_from_locales(&[Some(locale)]), "en", "{locale}");
        }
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
