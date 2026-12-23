import { invoke } from '@tauri-apps/api/core';
import { useI18n } from '@vasakgroup/tauri-plugin-i18n';
import { computed, reactive } from 'vue';
import { MAX_RATING } from '@/composables/useMediaMetadata';
import { useNotification } from '@/composables/useNotification';
import type { MediaItem } from '@/types/gallery';

/**
 * El flujo de culling por teclado: marcar una foto como **elegida** (pick) o
 * **rechazada** (reject), asignarle estrellas y, al final, mandar todas las
 * rechazadas a la papelera de una sola acción.
 *
 * Las marcas pick/reject son **de la sesión**: viven en memoria mientras dura el
 * culling, se comparten entre la grilla y el visor, y sobreviven a navegar y a
 * cambiar de filtro. Se reinician al reabrir la aplicación —es el modelo de
 * culling de siempre: marcás y después borrás las rechazadas en la misma
 * sesión—. Las **estrellas**, en cambio, se persisten con el `set_rating` que ya
 * existe (sidecar XMP + cache): esto es el flujo de teclado por encima, no una
 * reimplementación del puntaje.
 */

/** Una marca de culling: elegida o rechazada. Sin marca es «sin decidir». */
export type CullMark = 'pick' | 'reject';

/**
 * Lo que una tecla significa en el culling, o `null` si la tecla no es del
 * culling. `rate` trae el puntaje (0–5; 0 lo quita).
 */
export type CullingAction =
	| { kind: 'pick' }
	| { kind: 'reject' }
	| { kind: 'unflag' }
	| { kind: 'rate'; value: number }
	| null;

/**
 * Traduce una tecla a una acción de culling, al estilo de los cullers de fotos:
 * `P` elige, `X` rechaza, `U` quita la marca, y `0`–`5` fijan las estrellas
 * (`0` las quita). Cualquier otra tecla no es del culling (`null`). No distingue
 * mayúsculas: `P` y `p` son lo mismo.
 */
export function cullingActionForKey(key: string): CullingAction {
	const k = key.toLowerCase();
	if (k === 'p') return { kind: 'pick' };
	if (k === 'x') return { kind: 'reject' };
	if (k === 'u') return { kind: 'unflag' };
	// Un solo dígito entre 0 y el máximo (5): `6`–`9` no son un puntaje válido.
	if (k.length === 1 && k >= '0' && k <= String(MAX_RATING)) {
		return { kind: 'rate', value: Number(k) };
	}
	return null;
}

/**
 * La marca que resulta de apretar `pressed` sobre la marca `current`: apretar la
 * que ya está la **quita** (vuelve a «sin decidir»), apretar otra la cambia. Así
 * `X` sobre una rechazada la des-rechaza, como un interruptor.
 */
export function nextMark(current: CullMark | undefined, pressed: CullMark): CullMark | undefined {
	return current === pressed ? undefined : pressed;
}

/**
 * El índice que resulta de mover el foco con una flecha sobre la grilla.
 *
 * La grilla NO es una sola rejilla continua: cada mes es su propia rejilla de
 * `columns` columnas, apiladas una debajo de otra (todas del mismo ancho). Por
 * eso `monthCounts` lleva cuántas fotos tiene cada mes, en orden visual: así
 * arriba/abajo respetan la columna al cruzar el borde entre dos meses —si no,
 * bajar desde el último renglón (parcial) de un mes caía en la columna
 * equivocada del siguiente—. Izquierda/derecha y `Home`/`End` recorren el orden
 * plano. Nunca se sale del rango: un movimiento que caería afuera deja el foco
 * donde estaba. Es sólo aritmética, para poder probarla; las columnas las mide
 * el componente del DOM.
 */
export function nextGridIndex(
	current: number,
	key: string,
	columns: number,
	monthCounts: number[]
): number {
	const total = monthCounts.reduce((sum, count) => sum + count, 0);
	if (total <= 0) return current;
	const cols = Math.max(1, Math.floor(columns));
	const clampFlat = (i: number) => Math.min(total - 1, Math.max(0, i));
	const cur = clampFlat(current);

	switch (key) {
		case 'ArrowRight':
			return clampFlat(cur + 1);
		case 'ArrowLeft':
			return clampFlat(cur - 1);
		case 'Home':
			return 0;
		case 'End':
			return total - 1;
	}
	if (key !== 'ArrowUp' && key !== 'ArrowDown') return cur;

	// Ubicar en qué mes cae el foco y su índice local dentro de ese mes.
	let month = 0;
	let start = 0;
	while (month < monthCounts.length - 1 && cur >= start + monthCounts[month]) {
		start += monthCounts[month];
		month += 1;
	}
	const count = monthCounts[month];
	const local = cur - start;
	const col = local % cols;

	if (key === 'ArrowDown') {
		const down = local + cols;
		// Hay un renglón abajo en el mismo mes: misma columna.
		if (down < count) return start + down;
		// Si no, al primer renglón del mes siguiente, misma columna (acotada a lo
		// que ese renglón tiene). Sin mes siguiente, no se mueve.
		const nextCount = monthCounts[month + 1] ?? 0;
		if (nextCount === 0) return cur;
		const nextFirstRow = Math.min(cols, nextCount);
		return start + count + Math.min(col, nextFirstRow - 1);
	}

	// ArrowUp: hay un renglón arriba en el mismo mes.
	const up = local - cols;
	if (up >= 0) return start + up;
	// Si no, al último renglón del mes anterior, misma columna (acotada). Sin mes
	// anterior, no se mueve.
	if (month === 0) return cur;
	const prevCount = monthCounts[month - 1];
	const prevStart = start - prevCount;
	const lastRowStart = Math.floor((prevCount - 1) / cols) * cols;
	const lastRowCount = prevCount - lastRowStart;
	return prevStart + lastRowStart + Math.min(col, lastRowCount - 1);
}

/** Una ruta que no se pudo mandar a la papelera, con el motivo. */
export interface TrashFailure {
	path: string;
	error: string;
}

/** El resultado del borrado en lote: cuántas entraron y cuáles fallaron. */
export interface TrashReport {
	trashed: number;
	failed: TrashFailure[];
}

/** Lo que se guarda por foto marcada: la marca y su ruta (para la papelera). */
interface MarkEntry {
	mark: CullMark;
	path: string;
}

/**
 * Las marcas pick/reject de la sesión, por id de media. Es un **singleton de
 * módulo**: la grilla, el visor y la vista comparten exactamente el mismo
 * estado, así marcar en un lado se ve en el otro. Reactivo (Vue observa los
 * `Map`), para que las tarjetas y el conteo se repinten al marcar.
 *
 * Guarda también la **ruta** de cada foto marcada: así «mandar las rechazadas a
 * la papelera» no depende de que esas fotos sigan a la vista en la grilla —el
 * filtro pudo haber cambiado desde que se marcaron—; la marca lleva consigo con
 * qué archivo borrar.
 */
const marks = reactive(new Map<number, MarkEntry>());

export function useCulling() {
	const { notify } = useNotification();
	const { t } = useI18n();

	/** La marca de una foto, o `undefined` si no tiene. */
	function markOf(id: number): CullMark | undefined {
		return marks.get(id)?.mark;
	}

	/**
	 * Aplica una marca a una foto, con el interruptor de [`nextMark`] (apretar la
	 * que ya está la quita). Recibe la foto, no sólo el id, para recordar su ruta.
	 */
	function applyMark(item: MediaItem, pressed: CullMark) {
		const next = nextMark(marks.get(item.id)?.mark, pressed);
		if (next === undefined) marks.delete(item.id);
		else marks.set(item.id, { mark: next, path: item.original_path });
	}

	/** Quita la marca de una foto (la tecla `U`). */
	function unflag(id: number) {
		marks.delete(id);
	}

	/** Limpia las marcas dadas, o todas si no se dan ids. */
	function clearMarks(ids?: number[]) {
		if (ids === undefined) {
			marks.clear();
			return;
		}
		for (const id of ids) marks.delete(id);
	}

	const pickCount = computed(() => countMarks('pick'));
	const rejectCount = computed(() => countMarks('reject'));

	/** Las rutas de todas las fotos marcadas como rechazadas. */
	function rejectedPaths(): string[] {
		const paths: string[] = [];
		for (const entry of marks.values()) if (entry.mark === 'reject') paths.push(entry.path);
		return paths;
	}

	/**
	 * Manda a la papelera todas las rechazadas de la sesión, de una sola acción
	 * (`delete_many_to_trash`). Limpia la marca de las que **sí** entraron —las
	 * que fallaron la conservan, para no perderlas de vista— y devuelve el
	 * reporte. Devuelve `undefined` si no había ninguna rechazada o si el comando
	 * falló entero (ya se avisó).
	 */
	async function trashRejected(): Promise<TrashReport | undefined> {
		const paths = rejectedPaths();
		if (paths.length === 0) return undefined;
		// Las rutas que de verdad se mandaron, congeladas antes del `await`: durante
		// la llamada la persona puede rechazar otra foto (el diálogo se cierra al
		// confirmar), y esa no entró al lote. Sólo se limpia la marca de las que se
		// enviaron y no fallaron; una rechazada después conserva la suya.
		const submitted = new Set(paths);
		try {
			const report = await invoke<TrashReport>('delete_many_to_trash', { paths });
			const failedPaths = new Set(report.failed.map((failure) => failure.path));
			for (const [id, entry] of [...marks.entries()]) {
				if (entry.mark === 'reject' && submitted.has(entry.path) && !failedPaths.has(entry.path)) {
					marks.delete(id);
				}
			}
			return report;
		} catch (error) {
			notify(t('notifications.trashError').replace('{0}', String(error)), 'error');
			return undefined;
		}
	}

	return {
		markOf,
		applyMark,
		unflag,
		clearMarks,
		pickCount,
		rejectCount,
		rejectedPaths,
		trashRejected,
	};
}

/** Cuántas fotos tienen una marca dada, para los conteos reactivos. */
function countMarks(mark: CullMark): number {
	let count = 0;
	for (const entry of marks.values()) if (entry.mark === mark) count += 1;
	return count;
}
