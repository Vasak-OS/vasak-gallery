/**
 * Lo que la galería lee de la configuración del sistema (`vasak.conf`, vía
 * `tauri-plugin-config-manager`) y que el plugin no tipa.
 *
 * La preferencia del mini-mapa no vive dentro de la galería: la enciende quien
 * usa el sistema desde «Configuración» (vasak-settings, en «Privacidad y
 * seguridad»), su valor de fábrica está en el skel de `vasak-desktop-settings`
 * y acá sólo se lee. El contrato son tres piezas que tienen que decir lo mismo
 * en los tres repositorios: la sección `gallery`, la clave `embed_map` y que
 * **ausente significa apagado**.
 *
 * Se comprueba el tipo en lugar de afirmarlo: el archivo se puede editar a mano,
 * así que un valor que no es un booleano vale por «apagado». Nunca se enciende
 * solo —mostrar el mapa saca las coordenadas de cada foto a un servidor de
 * teselas— así que la duda siempre cae del lado de no salir a la red.
 */

/** La sección de la galería en `vasak.conf`. Compartida con vasak-settings y el skel. */
export const GALLERY_SECTION = 'gallery';

/** La clave del mini-mapa embebido del visor. Compartida con vasak-settings y el skel. */
export const EMBED_MAP_KEY = 'embed_map';

/**
 * Si el mini-mapa embebido del visor está encendido.
 *
 * `config` es lo que devuelve el config-manager (el objeto entero o `null`): se
 * recorre con cuidado porque ninguna de sus partes está garantizada.
 */
export function readEmbedMap(config: unknown): boolean {
	const section =
		config && typeof config === 'object'
			? ((config as Record<string, unknown>)[GALLERY_SECTION] as
					| Record<string, unknown>
					| undefined)
			: undefined;
	const value = section?.[EMBED_MAP_KEY];
	return typeof value === 'boolean' ? value : false;
}
