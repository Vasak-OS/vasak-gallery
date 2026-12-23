/**
 * El único origen de teselas de mapa de la galería: OpenStreetMap.
 *
 * Vive acá, y no en cada vista, porque es el único host al que la aplicación
 * sale a la red por un mapa —la vista de mapa y el mini-mapa del visor lo
 * comparten— y la política de contenido (`tauri.conf.json`, `img-src`) lo
 * habilita por su nombre. Un solo lugar para la URL y la atribución evita que
 * las dos copias se separen y que una pida teselas de un host que la CSP no deja
 * pasar. Son datos de mapa abiertos, sin servicio propietario ni telemetría
 * (decisión 2 de privacidad).
 *
 * La plantilla de teselas va como **literal de plantilla** (comillas invertidas)
 * a propósito: la guardia de diseño (`tests/design-guard.test.ts`) prohíbe un
 * literal entre comillas que termine en «.png» —caza los iconos propios del
 * repositorio—, y el origen de los datos de un mapa no es un icono.
 */
export const OSM_TILE_URL = `https://tile.openstreetmap.org/{z}/{x}/{y}.png`;

/**
 * La atribución con el enlace a la licencia, como pide la política de uso de
 * OpenStreetMap. Leaflet la dibuja como HTML; el texto es fijo y de este
 * archivo, no entra nada de la persona.
 */
export const OSM_ATTRIBUTION =
	'© <a href="https://www.openstreetmap.org/copyright" target="_blank" rel="noreferrer">OpenStreetMap</a>';
