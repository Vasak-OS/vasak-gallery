/**
 * Las sugerencias del campo de búsqueda unificado, armadas en funciones puras
 * para que la vista sólo cablee el `invoke` y el teclado.
 *
 * Dos orígenes, una sola lista:
 *
 * - **Etiquetas** (`tag`): las trae el backend ya ordenadas (`search_suggestions`)
 *   y se muestran por su hoja, con la ruta completa debajo si son jerárquicas.
 *   Elegir una pone su ruta como texto de búsqueda, que la búsqueda unificada
 *   encuentra en los tags.
 * - **Tipo** (`type`): «Imágenes» o «Videos» cuando lo escrito es prefijo de su
 *   nombre localizado. No es texto sino un filtro: elegirla aplica el filtro de
 *   tipo, que se combina con todo lo demás. Por eso se arma en el front, que es
 *   quien conoce el idioma; el backend no.
 */
import { TAG_SEPARATOR, tagLeaf } from '@/composables/useTagTree';

export type SuggestionKind = 'tag' | 'type';

export interface SearchSuggestion {
	kind: SuggestionKind;
	/** Lo que se aplica al elegirla: la ruta de la etiqueta, o `image`/`video`. */
	value: string;
	/** Lo que se muestra: la hoja de la etiqueta, o el nombre localizado del tipo. */
	label: string;
	/** Segunda línea: la ruta completa si la etiqueta es jerárquica, o la leyenda del tipo. */
	detail?: string;
}

/**
 * Convierte las rutas de etiquetas que devolvió el backend —ya ordenadas por
 * relevancia— en sugerencias. La hoja es la etiqueta; la ruta completa va de
 * detalle sólo cuando es jerárquica, para desambiguar dos hojas iguales de ramas
 * distintas sin ensuciar las etiquetas planas.
 */
export function tagSuggestions(paths: string[]): SearchSuggestion[] {
	return paths.map((path) => ({
		kind: 'tag',
		value: path,
		label: tagLeaf(path),
		detail: path.includes(TAG_SEPARATOR) ? path : undefined,
	}));
}

/**
 * Las sugerencias de tipo que coinciden con lo escrito: «Imágenes» o «Videos»
 * cuando el texto es prefijo de su nombre localizado (sin distinguir mayúsculas).
 * El texto en blanco no sugiere tipo: con el campo vacío no hay nada que
 * completar. `caption` es la leyenda que las marca como filtro de tipo.
 */
export function typeSuggestions(
	text: string,
	labels: { image: string; video: string },
	caption?: string
): SearchSuggestion[] {
	const needle = text.trim().toLowerCase();
	if (!needle) return [];
	const out: SearchSuggestion[] = [];
	if (labels.image.toLowerCase().startsWith(needle)) {
		out.push({ kind: 'type', value: 'image', label: labels.image, detail: caption });
	}
	if (labels.video.toLowerCase().startsWith(needle)) {
		out.push({ kind: 'type', value: 'video', label: labels.video, detail: caption });
	}
	return out;
}

/**
 * Junta las sugerencias de tipo (primero: son pocas y exactas) con las de
 * etiquetas, sin pasar de `limit`.
 */
export function mergeSuggestions(
	types: SearchSuggestion[],
	tags: SearchSuggestion[],
	limit: number
): SearchSuggestion[] {
	return [...types, ...tags].slice(0, limit);
}
