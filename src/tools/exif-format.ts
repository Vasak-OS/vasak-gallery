/**
 * El formateo de los metadatos EXIF para el panel de información del visor:
 * tiempo de exposición, apertura, ISO, distancia focal, dimensiones, tamaño de
 * archivo y coordenadas.
 *
 * Es lógica pura —texto a partir de números—, separada del componente para
 * poder probarla sin montar el visor. El backend devuelve los valores crudos
 * (un racional para la exposición, un número para la apertura…) y acá se
 * convierten en lo que se lee: `1/250 s`, `f/2.8`, `ISO 100`, `24 mm`.
 *
 * Las etiquetas que dependen del idioma —el hemisferio de una coordenada— no se
 * escriben acá: {@link formatCoordinate} las recibe ya traducidas, para que el
 * módulo no dependa del i18n y siga siendo puro.
 */

/** Un racional del EXIF —numerador/denominador— tal como llega del backend. */
export interface ExifRational {
	num: number;
	denom: number;
}

/** Una ubicación en grados decimales con signo. */
export interface Coordinates {
	lat: number;
	lon: number;
}

/** Los metadatos de una foto que devuelve el comando `photo_metadata`. */
export interface PhotoMetadata {
	cameraMake: string | null;
	cameraModel: string | null;
	lens: string | null;
	exposureTime: ExifRational | null;
	fNumber: number | null;
	iso: number | null;
	focalLength: number | null;
	takenAt: string | null;
	width: number | null;
	height: number | null;
	fileSize: number;
	coordinates: Coordinates | null;
}

/**
 * Un número sin ceros de más: `2` y no `2.0`, `2.8` y no `2.80`. Redondea a un
 * decimal, que es cuanto se muestra de una apertura o una distancia focal.
 */
function trimNumber(value: number): string {
	return Number.parseFloat(value.toFixed(1)).toString();
}

/** El máximo común divisor de dos enteros no negativos, para reducir fracciones. */
function gcd(a: number, b: number): number {
	let x = Math.abs(a);
	let y = Math.abs(b);
	while (y !== 0) {
		[x, y] = [y, x % y];
	}
	return x || 1;
}

/**
 * Marca y modelo en una sola línea, sin repetir la marca cuando el modelo ya la
 * incluye («Canon» + «Canon EOS R5» → «Canon EOS R5»). Se compara contra la
 * primera palabra de la marca, no contra la marca entera: muchas cámaras
 * escriben una marca larga en el EXIF —«NIKON CORPORATION» con el modelo «NIKON
 * D750»— y el modelo sólo repite el nombre comercial. `null` si no hay ninguno
 * de los dos.
 */
export function cameraLabel(make: string | null, model: string | null): string | null {
	const m = make?.trim() || null;
	const mod = model?.trim() || null;
	if (!m) return mod;
	if (!mod) return m;
	const brand = m.toLowerCase().split(/\s+/)[0] ?? '';
	return mod.toLowerCase().startsWith(brand) ? mod : `${m} ${mod}`;
}

/**
 * El tiempo de exposición legible:
 * - un segundo o más → segundos en decimal (`2 s`, `1.3 s`);
 * - menos de un segundo con recíproco (casi) entero → `1/N s` (`1/250 s`, el
 *   caso normal de las cámaras);
 * - menos de un segundo que no es `1/entero` → la fracción reducida tal cual
 *   (`4/5 s`, `2/125 s`). No se pasa a decimal porque `trimNumber` redondea a un
 *   decimal y una exposición muy corta —`2/125` = 0,016 s— se mostraría como
 *   `0 s`; la fracción conserva el valor exacto.
 *
 * `null` si no hay dato o el racional es inválido (denominador o numerador cero).
 */
export function formatExposureTime(time: ExifRational | null): string | null {
	if (!time || time.denom === 0 || time.num === 0) return null;
	const value = time.num / time.denom;
	if (!Number.isFinite(value) || value <= 0) return null;
	if (value >= 1) return `${trimNumber(value)} s`;
	const reciprocal = 1 / value;
	const whole = Math.round(reciprocal);
	// Sólo `1/N` cuando el recíproco es entero; si no, redondearlo cambiaría la
	// duración (0.8 s no es 1/1 s).
	if (Math.abs(reciprocal - whole) < 1e-6) return `1/${whole} s`;
	const divisor = gcd(time.num, time.denom);
	return `${time.num / divisor}/${time.denom / divisor} s`;
}

/** La apertura como número f: `f/2.8`. `null` si no hay dato o no es válido. */
export function formatAperture(fNumber: number | null): string | null {
	if (fNumber == null || !Number.isFinite(fNumber) || fNumber <= 0) return null;
	return `f/${trimNumber(fNumber)}`;
}

/** La sensibilidad: `ISO 100`. `null` si no hay dato o no es positivo. */
export function formatIso(iso: number | null): string | null {
	if (iso == null || !Number.isFinite(iso) || iso <= 0) return null;
	return `ISO ${Math.round(iso)}`;
}

/** La distancia focal en milímetros: `24 mm`. `null` si no hay dato o no es válido. */
export function formatFocalLength(mm: number | null): string | null {
	if (mm == null || !Number.isFinite(mm) || mm <= 0) return null;
	return `${trimNumber(mm)} mm`;
}

/** Las dimensiones en píxeles: `4000 × 3000`. `null` si falta alguna. */
export function formatDimensions(width: number | null, height: number | null): string | null {
	if (!width || !height) return null;
	return `${width} × ${height}`;
}

/**
 * El tamaño de archivo legible, en potencias de 1024: `840 B`, `12.5 KB`,
 * `3.2 MB`, `1.1 GB`. Los bytes exactos no llevan decimales; el resto, uno. Un
 * tamaño negativo o no finito da `null`.
 */
export function formatFileSize(bytes: number): string | null {
	if (!Number.isFinite(bytes) || bytes < 0) return null;
	if (bytes < 1024) return `${Math.round(bytes)} B`;
	const units = ['KB', 'MB', 'GB', 'TB'];
	let value = bytes / 1024;
	let unit = 0;
	while (value >= 1024 && unit < units.length - 1) {
		value /= 1024;
		unit += 1;
	}
	return `${trimNumber(value)} ${units[unit]}`;
}

/**
 * Una coordenada en grados con su hemisferio: `34.6037° S`. El valor absoluto va
 * con cuatro decimales (unos once metros) y la letra del hemisferio la decide el
 * signo: `positive` si es ≥ 0, `negative` si es negativo. Las letras llegan ya
 * traducidas —N/S para la latitud, E/O (u O/W) para la longitud— para no atar el
 * módulo al idioma.
 */
export function formatCoordinate(value: number, positive: string, negative: string): string {
	const hemisphere = value >= 0 ? positive : negative;
	return `${Math.abs(value).toFixed(4)}° ${hemisphere}`;
}

/**
 * La dirección de OpenStreetMap que centra el mapa en un punto y le pone un
 * marcador. Es lo que abre el enlace «ver en el mapa»: la red sólo se toca
 * cuando la persona lo activa, nunca al abrir el visor. Las coordenadas van con
 * seis decimales, de sobra para ubicar la foto.
 */
export function openStreetMapUrl(lat: number, lon: number): string {
	const la = lat.toFixed(6);
	const lo = lon.toFixed(6);
	return `https://www.openstreetmap.org/?mlat=${la}&mlon=${lo}#map=15/${la}/${lo}`;
}
