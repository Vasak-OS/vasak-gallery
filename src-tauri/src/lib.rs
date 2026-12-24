use std::path::PathBuf;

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
        .plugin(tauri_plugin_opener::init())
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
        .plugin(tauri_plugin_single_instance::init(|app, argv, cwd| {
            // La segunda invocación trae la ventana al frente y, si trae una
            // imagen como argumento, se la muestra en la ventana viva en vez de
            // levantar un segundo backend (la iniciativa Vasak-OS/.github#60).
            crate::instancia_unica::al_reabrir(app, argv, cwd);
        }))
        .plugin(tauri_plugin_vsk_contextual_menu::init())
        // La imagen que se abrió «con» la galería al arrancar en frío espera acá
        // hasta que el visor monta y la pide (`tomar_imagen_pendiente`).
        .manage(crate::instancia_unica::estado_inicial())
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
            crate::instancia_unica::tomar_imagen_pendiente,
        ])
        .run(tauri::generate_context!())
        .expect("error while running tauri application");
}

pub mod clipboard;
pub mod commands;
pub mod export;
pub mod indexer;
pub mod instancia_unica;

#[cfg(test)]
mod tests {
    use super::language_from_locales;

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
}
