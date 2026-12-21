import { invoke } from '@tauri-apps/api/core';
import { useI18n } from '@vasakgroup/tauri-plugin-i18n';
import { useNotification } from '@/composables/useNotification';
import type { DatePrecision } from '@/types/gallery';

/**
 * Edición y desplazamiento de la fecha de captura.
 *
 * Las funciones puras de este módulo reflejan la lógica del backend
 * (`capture_date.rs`) para dar respuesta inmediata en pantalla —validar la fecha
 * antes de mandarla, previsualizar un desplazamiento— sin pasar por el disco. El
 * índice sigue siendo la fuente de verdad: el backend canoniza y valida por su
 * cuenta, y estas funciones no lo reemplazan.
 */

/** El formato en que el índice guarda `created_at`: `YYYY-MM-DD HH:MM:SS`. */
const CREATED_AT_RE = /^(\d{4})-(\d{2})-(\d{2}) (\d{2}):(\d{2}):(\d{2})$/;

/**
 * El tope del desplazamiento, en segundos: cien años. Igual que
 * `MAX_OFFSET_SECONDS` del backend, para que la previsualización recorte donde
 * recorta el índice y no muestre una fecha que después no se va a guardar.
 */
export const MAX_OFFSET_SECONDS = 100 * 366 * 24 * 3600;

const SECONDS_PER_DAY = 24 * 3600;
const SECONDS_PER_HOUR = 3600;
const SECONDS_PER_MINUTE = 60;

/** Los componentes de una fecha de captura; el mes y el día pueden faltar. */
export interface CaptureDateFields {
	year: number;
	month: number | null;
	day: number | null;
	hour: number;
	minute: number;
	second: number;
}

/** Lo que espera el comando `set_capture_date` (claves en camelCase). */
export interface CaptureDateInput {
	year: number;
	month: number | null;
	day: number | null;
	hour: number;
	minute: number;
	second: number;
}

/** El desplazamiento con signo que espera `shift_capture_dates`. */
export interface CaptureOffset {
	days: number;
	hours: number;
	minutes: number;
	seconds: number;
}

/** Lo que devuelve un desplazamiento en lote. */
export interface ShiftReport {
	updated: number;
	xmp_errors: string[];
}

/** Dos dígitos con cero a la izquierda, para rearmar `YYYY-MM-DD HH:MM:SS`. */
function pad2(n: number): string {
	return String(n).padStart(2, '0');
}

/**
 * Parte un `created_at` del índice en sus componentes. Devuelve `null` si no
 * tiene el formato exacto `YYYY-MM-DD HH:MM:SS`. El índice siempre guarda la
 * fecha completa (la precisión parcial vive aparte, en `date_precision`), así que
 * el mes y el día vuelven siempre presentes.
 */
export function parseCreatedAt(createdAt: string): CaptureDateFields | null {
	const match = CREATED_AT_RE.exec(createdAt);
	if (!match) return null;
	return {
		year: Number(match[1]),
		month: Number(match[2]),
		day: Number(match[3]),
		hour: Number(match[4]),
		minute: Number(match[5]),
		second: Number(match[6]),
	};
}

/**
 * Los campos con los que arranca el editor para una foto, según su precisión: lo
 * que no es real se deja en blanco (`null`) para que la persona no corrija una
 * parte que el índice inventó. Sin precisión fijada se muestran todos (la fecha
 * que derivó el escaneo), listos para corregir.
 */
export function editableFields(
	createdAt: string,
	precision: DatePrecision | null | undefined
): CaptureDateFields | null {
	const fields = parseCreatedAt(createdAt);
	if (!fields) return null;
	if (precision === 'year') return { ...fields, month: null, day: null };
	if (precision === 'month') return { ...fields, day: null };
	return fields;
}

/**
 * Un `Date` UTC con el año tal cual, incluso de 0 a 99. `Date.UTC(99, …)` toma el
 * 99 como 1999; `setUTCFullYear` lo fija al año pedido sin ese corrimiento.
 */
function utcDate(year: number, month: number, day: number, ms = 0): Date {
	const date = new Date(ms);
	date.setUTCFullYear(year, month - 1, day);
	return date;
}

/** El día es `>= 1`, el mes `1..12`; distingue días reales de cada mes y año. */
function isRealCalendarDay(year: number, month: number, day: number): boolean {
	const date = utcDate(year, month, day);
	return (
		date.getUTCFullYear() === year && date.getUTCMonth() === month - 1 && date.getUTCDate() === day
	);
}

/**
 * Si la fecha es válida para guardarla. Refleja lo que acepta `canonical` del
 * backend: un día sin mes no vale, el mes va de 1 a 12, y el día tiene que ser
 * real para ese mes y año (29 de febrero sólo en bisiesto). Sólo el año, o el año
 * y el mes, son fechas válidas (copias escaneadas sin fecha completa).
 */
export function isValidDate(year: number, month: number | null, day: number | null): boolean {
	if (!Number.isInteger(year)) return false;
	if (month === null) {
		// Un día sin mes no se puede ubicar: igual que en el backend, no vale.
		return day === null;
	}
	if (!Number.isInteger(month) || month < 1 || month > 12) return false;
	if (day === null) return true;
	if (!Number.isInteger(day) || day < 1 || day > 31) return false;
	return isRealCalendarDay(year, month, day);
}

/** Si la hora es válida: horas `0..23`, minutos y segundos `0..59`. */
export function isValidTime(hour: number, minute: number, second: number): boolean {
	const inRange = (n: number, max: number) => Number.isInteger(n) && n >= 0 && n <= max;
	return inRange(hour, 23) && inRange(minute, 59) && inRange(second, 59);
}

/** La precisión que resulta de los campos: completa, sólo mes, o sólo año. */
export function precisionOf(fields: CaptureDateFields): DatePrecision {
	if (fields.month === null) return 'year';
	if (fields.day === null) return 'month';
	return 'full';
}

/**
 * El `created_at` completo que el índice guardará para estos campos, para
 * reflejarlo en la grilla sin volver a leer de la base. Refleja el relleno de
 * `canonical` del backend: el mes y el día que faltan son `01`, y la hora que no
 * se editó es `00:00:00`. La fecha efectiva es la que agrupa y ordena; la
 * precisión, aparte, dice qué parte es real.
 */
export function effectiveCreatedAt(fields: CaptureDateFields): string {
	const year = String(fields.year).padStart(4, '0');
	return (
		`${year}-${pad2(fields.month ?? 1)}-${pad2(fields.day ?? 1)} ` +
		`${pad2(fields.hour)}:${pad2(fields.minute)}:${pad2(fields.second)}`
	);
}

/** Arma el payload de `set_capture_date` desde los campos del editor. */
export function toCaptureDateInput(fields: CaptureDateFields): CaptureDateInput {
	return {
		year: fields.year,
		month: fields.month,
		day: fields.day,
		hour: fields.hour,
		minute: fields.minute,
		second: fields.second,
	};
}

/**
 * El desplazamiento total en segundos, recortado al tope de cien años en cada
 * sentido. Igual que `offset_seconds` + el recorte de `shift` del backend, para
 * que la previsualización coincida con lo que se va a guardar.
 */
export function offsetToSeconds(offset: CaptureOffset): number {
	const total =
		offset.days * SECONDS_PER_DAY +
		offset.hours * SECONDS_PER_HOUR +
		offset.minutes * SECONDS_PER_MINUTE +
		offset.seconds;
	if (total > MAX_OFFSET_SECONDS) return MAX_OFFSET_SECONDS;
	if (total < -MAX_OFFSET_SECONDS) return -MAX_OFFSET_SECONDS;
	return total;
}

/**
 * Previsualiza a qué `created_at` lleva un desplazamiento, sin tocar el disco.
 * Como el backend, hace la cuenta sobre la fecha desnuda (sin huso ni horario de
 * verano): un desplazamiento de un día son siempre 86 400 segundos. Devuelve
 * `null` si la fecha de partida no se puede parsear.
 */
export function shiftPreview(createdAt: string, offsetSeconds: number): string | null {
	const fields = parseCreatedAt(createdAt);
	if (!fields) return null;
	const base = utcDate(fields.year, fields.month ?? 1, fields.day ?? 1);
	base.setUTCHours(fields.hour, fields.minute, fields.second, 0);
	const shifted = new Date(base.getTime() + offsetSeconds * 1000);
	if (Number.isNaN(shifted.getTime())) return null;
	const year = shifted.getUTCFullYear();
	// Como el backend, un año fuera de 1..9999 no se puede representar en el formato
	// guardado: no hay previsualización válida.
	if (year < 1 || year > 9999) return null;
	return (
		`${String(year).padStart(4, '0')}-${pad2(shifted.getUTCMonth() + 1)}-${pad2(shifted.getUTCDate())} ` +
		`${pad2(shifted.getUTCHours())}:${pad2(shifted.getUTCMinutes())}:${pad2(shifted.getUTCSeconds())}`
	);
}

/**
 * Fijar la fecha de captura de una imagen y desplazar la de un lote. Cada función
 * avisa con una notificación si el backend falla y devuelve `undefined`; el que
 * llama no vuelve a avisar.
 */
export function useCaptureDate() {
	const { notify } = useNotification();
	const { t } = useI18n();

	/**
	 * Fija la fecha de una imagen. Devuelve la precisión guardada, o `undefined`
	 * si falló (ya avisó con una notificación de error).
	 */
	async function saveCaptureDate(
		path: string,
		fields: CaptureDateFields,
		writeXmp: boolean
	): Promise<DatePrecision | undefined> {
		try {
			await invoke('set_capture_date', {
				path,
				date: toCaptureDateInput(fields),
				writeXmp,
			});
			return precisionOf(fields);
		} catch (error) {
			notify(t('notifications.captureDateError').replace('{0}', String(error)), 'error');
			return undefined;
		}
	}

	/**
	 * Desplaza la fecha de varias imágenes por un offset con signo. Devuelve el
	 * informe (cuántas se movieron y los errores de XMP), o `undefined` si falló
	 * el desplazamiento mismo. Un offset cero lo rechaza el backend.
	 */
	async function shiftCaptureDates(
		paths: string[],
		offset: CaptureOffset,
		writeXmp: boolean
	): Promise<ShiftReport | undefined> {
		try {
			return await invoke<ShiftReport>('shift_capture_dates', { paths, offset, writeXmp });
		} catch (error) {
			notify(t('notifications.shiftDatesError').replace('{0}', String(error)), 'error');
			return undefined;
		}
	}

	return { saveCaptureDate, shiftCaptureDates };
}
