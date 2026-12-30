import { invoke } from '@tauri-apps/api/core';
import { useI18n } from '@vasakgroup/tauri-plugin-i18n';
import { computed, ref } from 'vue';
import { useNotification } from '@/composables/useNotification';
import type { CropRect, EditSettings } from '@/types/gallery';

/**
 * Edición no destructiva en el visor: recorte, rotación, enderezado y ajustes
 * (brillo, contraste, saturación). La lógica —normalizar los parámetros, decidir
 * si cambian algo, armar los strings de CSS para la vista previa, mover y
 * redimensionar el recorte, y el historial de deshacer/rehacer— vive en funciones
 * **puras** acá arriba, separadas del estado reactivo y del I/O (los comandos
 * `get_edits`/`set_edits`), para poder probarla sola.
 *
 * El color se calcula con las fórmulas de los filtros CSS homónimos, las mismas
 * que aplica el backend sobre los píxeles: así la vista previa del editor y la
 * foto exportada coinciden.
 */

/** Parámetros neutros: equivalen a «sin editar». */
export const DEFAULT_EDITS: EditSettings = {
	rotation: 0,
	straighten: 0,
	crop: null,
	brightness: 1,
	contrast: 1,
	saturation: 1,
	autoExposure: false,
	autoColor: false,
	whiteBalance: false,
};

/** El recorte más chico permitido, en fracción del lado (evita un recorte de cero). */
export const MIN_CROP = 0.01;
/** El enderezado se limita a este rango, en grados. */
export const MAX_STRAIGHTEN = 45;
/** Los factores de color se limitan a `[0, FACTOR_MAX]`. */
export const FACTOR_MAX = 2;
const EPS = 1e-4;

/** Lleva una rotación cualquiera al múltiplo de 90° más cercano dentro de 0..359. */
export function snapRotation(deg: number): number {
	if (!Number.isFinite(deg)) return 0;
	const m = ((Math.round(deg) % 360) + 360) % 360;
	return (Math.round(m / 90) % 4) * 90;
}

/** Gira 90° a la izquierda (sentido antihorario), con vuelta. */
export function rotateLeft(rotation: number): number {
	return snapRotation(snapRotation(rotation) + 270);
}

/** Gira 90° a la derecha (sentido horario), con vuelta. */
export function rotateRight(rotation: number): number {
	return snapRotation(snapRotation(rotation) + 90);
}

/** Acota un factor de color a `[0, FACTOR_MAX]`; lo no finito cae al neutro `1`. */
export function clampFactor(v: number): number {
	if (!Number.isFinite(v)) return 1;
	return Math.min(FACTOR_MAX, Math.max(0, v));
}

/** Acota el ángulo de enderezado a `[-MAX_STRAIGHTEN, MAX_STRAIGHTEN]`. */
export function clampStraighten(v: number): number {
	if (!Number.isFinite(v)) return 0;
	return Math.min(MAX_STRAIGHTEN, Math.max(-MAX_STRAIGHTEN, v));
}

/** Un deslizador de −100..100 ⇄ un factor con 1 neutro (−100 → 0, +100 → 2). */
export function sliderToFactor(slider: number): number {
	return clampFactor(1 + slider / 100);
}

/** El valor de deslizador que corresponde a un factor (inverso de [`sliderToFactor`]). */
export function factorToSlider(factor: number): number {
	return Math.round((clampFactor(factor) - 1) * 100);
}

function clamp01(v: number): number {
	if (!Number.isFinite(v)) return 0;
	return Math.min(1, Math.max(0, v));
}

/**
 * Deja un recorte en forma canónica: cada borde en `[0, 1]`, ordenado y con un
 * tamaño mínimo. Devuelve `null` si cubre (casi) todo el cuadro, que equivale a no
 * recortar.
 */
export function normalizeCrop(crop: CropRect | null | undefined): CropRect | null {
	if (!crop) return null;
	let left = clamp01(crop.left);
	let right = clamp01(crop.right);
	let top = clamp01(crop.top);
	let bottom = clamp01(crop.bottom);
	if (left > right) [left, right] = [right, left];
	if (top > bottom) [top, bottom] = [bottom, top];
	if (right - left < MIN_CROP) {
		if (left + MIN_CROP <= 1) right = left + MIN_CROP;
		else left = right - MIN_CROP;
	}
	if (bottom - top < MIN_CROP) {
		if (top + MIN_CROP <= 1) bottom = top + MIN_CROP;
		else top = bottom - MIN_CROP;
	}
	if (left <= EPS && top <= EPS && right >= 1 - EPS && bottom >= 1 - EPS) {
		return null;
	}
	return { left, top, right, bottom };
}

/** Deja todos los parámetros en forma canónica. Comparar dos resultados es estable. */
export function normalizeEdits(edits: EditSettings): EditSettings {
	return {
		rotation: snapRotation(edits.rotation),
		straighten: clampStraighten(edits.straighten),
		crop: normalizeCrop(edits.crop),
		brightness: clampFactor(edits.brightness),
		contrast: clampFactor(edits.contrast),
		saturation: clampFactor(edits.saturation),
		autoExposure: !!edits.autoExposure,
		autoColor: !!edits.autoColor,
		whiteBalance: !!edits.whiteBalance,
	};
}

/** ¿Estos parámetros (una vez normalizados) no cambian nada? */
export function isIdentity(edits: EditSettings): boolean {
	const n = normalizeEdits(edits);
	return (
		n.rotation === 0 &&
		Math.abs(n.straighten) <= EPS &&
		n.crop === null &&
		Math.abs(n.brightness - 1) <= EPS &&
		Math.abs(n.contrast - 1) <= EPS &&
		Math.abs(n.saturation - 1) <= EPS &&
		!n.autoExposure &&
		!n.autoColor &&
		!n.whiteBalance
	);
}

/** El `filter` de CSS que reproduce los ajustes de color (mismas fórmulas que el render). */
export function cssFilter(edits: EditSettings): string {
	const n = normalizeEdits(edits);
	return `brightness(${n.brightness}) contrast(${n.contrast}) saturate(${n.saturation})`;
}

/** El `transform` de CSS para la vista previa: rotación de 90° + enderezado fino. */
export function cssTransform(edits: EditSettings): string {
	const n = normalizeEdits(edits);
	const deg = n.rotation + n.straighten;
	return `rotate(${deg}deg)`;
}

// ── Recorte interactivo ─────────────────────────────────────────────────────────

/** Un rectángulo en píxeles de pantalla. */
export interface PixelRect {
	x: number;
	y: number;
	width: number;
	height: number;
}

/**
 * El rectángulo que ocupa una imagen de proporción `imgAspect` (ancho/alto)
 * dentro de un área `stageW`×`stageH` con `object-fit: contain` (centrada, sin
 * recortar). Sirve para mapear el recorte (en fracciones de la imagen) a píxeles
 * de la pantalla y viceversa.
 */
export function containedRect(stageW: number, stageH: number, imgAspect: number): PixelRect {
	if (stageW <= 0 || stageH <= 0 || !Number.isFinite(imgAspect) || imgAspect <= 0) {
		return { x: 0, y: 0, width: Math.max(0, stageW), height: Math.max(0, stageH) };
	}
	const stageAspect = stageW / stageH;
	let width: number;
	let height: number;
	if (imgAspect > stageAspect) {
		// La imagen es más ancha: toca los lados.
		width = stageW;
		height = stageW / imgAspect;
	} else {
		height = stageH;
		width = stageH * imgAspect;
	}
	return {
		x: (stageW - width) / 2,
		y: (stageH - height) / 2,
		width,
		height,
	};
}

/** El recorte (fracciones) llevado a un rectángulo de pantalla dentro de `imageRect`. */
export function cropToPixels(crop: CropRect, imageRect: PixelRect): PixelRect {
	return {
		x: imageRect.x + crop.left * imageRect.width,
		y: imageRect.y + crop.top * imageRect.height,
		width: (crop.right - crop.left) * imageRect.width,
		height: (crop.bottom - crop.top) * imageRect.height,
	};
}

/** Un punto de pantalla llevado a fracciones (0..1) dentro de `imageRect`, acotado. */
export function pointToFraction(
	px: number,
	py: number,
	imageRect: PixelRect
): { fx: number; fy: number } {
	const fx = imageRect.width > 0 ? (px - imageRect.x) / imageRect.width : 0;
	const fy = imageRect.height > 0 ? (py - imageRect.y) / imageRect.height : 0;
	return { fx: clamp01(fx), fy: clamp01(fy) };
}

/** Las ocho asas del recorte, más el interior para moverlo. */
export type CropHandle = 'nw' | 'n' | 'ne' | 'e' | 'se' | 's' | 'sw' | 'w' | 'move';

/**
 * Redimensiona (o mueve, con la asa `move`) un recorte arrastrando una asa a la
 * fracción `(fx, fy)`. Mantiene `left < right` y `top < bottom`, cada borde en
 * `[0, 1]` y un tamaño mínimo. `move` desplaza todo el recorte sin pasarse de los
 * bordes, usando el delta respecto del centro actual.
 */
export function resizeCropByHandle(
	crop: CropRect,
	handle: CropHandle,
	fx: number,
	fy: number
): CropRect {
	const x = clamp01(fx);
	const y = clamp01(fy);
	let { left, top, right, bottom } = crop;

	if (handle === 'move') {
		const w = right - left;
		const h = bottom - top;
		let newLeft = clamp01(x - w / 2);
		let newTop = clamp01(y - h / 2);
		newLeft = Math.min(newLeft, 1 - w);
		newTop = Math.min(newTop, 1 - h);
		return { left: newLeft, top: newTop, right: newLeft + w, bottom: newTop + h };
	}

	if (handle.includes('w')) left = Math.min(x, right - MIN_CROP);
	if (handle.includes('e')) right = Math.max(x, left + MIN_CROP);
	if (handle.includes('n')) top = Math.min(y, bottom - MIN_CROP);
	if (handle.includes('s')) bottom = Math.max(y, top + MIN_CROP);

	return { left, top, right, bottom };
}

/**
 * Un recorte centrado con la proporción `ratio` (ancho/alto en píxeles reales),
 * lo más grande que entre en una imagen de proporción `imageAspect` (ancho/alto).
 * Sirve para los botones de proporción (1:1, 4:3, 16:9…). Las fracciones tienen en
 * cuenta que la imagen no es cuadrada: una proporción 1:1 sobre una foto apaisada
 * da un recorte más angosto en fracción horizontal que vertical.
 */
export function centeredCropForAspect(ratio: number, imageAspect: number): CropRect {
	if (!Number.isFinite(ratio) || ratio <= 0 || !Number.isFinite(imageAspect) || imageAspect <= 0) {
		return { ...CROP_FULL };
	}
	// Proporción del recorte en espacio de fracciones (w_frac / h_frac).
	const fracAspect = ratio / imageAspect;
	let w = 1;
	let h = 1;
	if (fracAspect >= 1) {
		h = 1 / fracAspect;
	} else {
		w = fracAspect;
	}
	const left = (1 - w) / 2;
	const top = (1 - h) / 2;
	return { left, top, right: left + w, bottom: top + h };
}

/** El recorte que cubre todo el cuadro. */
export const CROP_FULL: CropRect = { left: 0, top: 0, right: 1, bottom: 1 };

// ── Historial de deshacer / rehacer ─────────────────────────────────────────────

/** Un historial con el presente, lo anterior (`past`) y lo rehecho (`future`). */
export interface History<T> {
	past: T[];
	present: T;
	future: T[];
}

export function historyInit<T>(present: T): History<T> {
	return { past: [], present, future: [] };
}

/**
 * Empuja un valor nuevo como presente. Si es igual al presente (misma forma JSON)
 * no hace nada: así arrastrar un deslizador sin soltarlo no llena el historial de
 * estados repetidos. Cualquier cambio nuevo descarta lo rehecho.
 */
export function historyPush<T>(history: History<T>, next: T): History<T> {
	if (JSON.stringify(next) === JSON.stringify(history.present)) return history;
	return {
		past: [...history.past, history.present],
		present: next,
		future: [],
	};
}

export function canUndo<T>(history: History<T>): boolean {
	return history.past.length > 0;
}

export function canRedo<T>(history: History<T>): boolean {
	return history.future.length > 0;
}

export function historyUndo<T>(history: History<T>): History<T> {
	if (history.past.length === 0) return history;
	const present = history.past[history.past.length - 1];
	return {
		past: history.past.slice(0, -1),
		present,
		future: [history.present, ...history.future],
	};
}

export function historyRedo<T>(history: History<T>): History<T> {
	if (history.future.length === 0) return history;
	const [present, ...future] = history.future;
	return {
		past: [...history.past, history.present],
		present,
		future,
	};
}

// ── Composable ──────────────────────────────────────────────────────────────────

/**
 * El estado reactivo del editor para una foto: carga los parámetros guardados,
 * los edita con historial y los persiste. El I/O va por los comandos
 * `get_edits`/`set_edits`; el original nunca se toca.
 */
export function useImageEditor() {
	const { t } = useI18n();
	const { notify } = useNotification();

	const history = ref<History<EditSettings>>(historyInit({ ...DEFAULT_EDITS }));
	/** Lo último que quedó guardado, para saber si hay cambios sin guardar. */
	const saved = ref<EditSettings>({ ...DEFAULT_EDITS });
	/**
	 * El valor **crudo** que devolvió el backend (`get_edits` al cargar, `set_edits`
	 * al guardar), sin la normalización de JS. Es lo que se manda como `base` del
	 * guardado: el backend compara la baseline contra el sidecar en su propio espacio
	 * de `f32`, así que una normalización distinta de JS (p.ej. el ancho mínimo de
	 * recorte, que redondea un borde distinto que Rust) no debe mover la baseline y
	 * fingir un conflicto. `saved` queda para `isDirty` y la vista.
	 */
	const baseline = ref<EditSettings>({ ...DEFAULT_EDITS });
	const isSaving = ref(false);
	/** `true` mientras se cargan los parámetros guardados (antes, no hay con qué editar). */
	const isLoading = ref(false);
	/**
	 * `true` si la última carga falló (p.ej. el sidecar existe pero no se pudo
	 * leer). En ese caso no hay una baseline confiable: se bloquea toda edición y
	 * el guardado, para no pisar con lo neutro las ediciones que el sidecar sí
	 * tenía. Se limpia al reintentar la carga.
	 */
	const loadError = ref(false);
	/**
	 * Un sello que crece en cada `load`. La carga es asíncrona; si se pide otra
	 * (o se cambia de foto) antes de que vuelva la primera, la primera ya no
	 * corresponde y no se aplica: así un resultado viejo no pisa una sesión nueva.
	 */
	let loadToken = 0;

	const current = computed(() => history.value.present);
	const hasEdits = computed(() => !isIdentity(current.value));
	const isDirty = computed(
		() =>
			JSON.stringify(normalizeEdits(current.value)) !== JSON.stringify(normalizeEdits(saved.value))
	);
	const undoable = computed(() => canUndo(history.value));
	const redoable = computed(() => canRedo(history.value));
	/**
	 * El editor está bloqueado: cargando, guardando, o con la carga fallida. No se
	 * aceptan cambios. Evita que una edición hecha durante la carga la pise el
	 * resultado que llega después, que un cambio durante el guardado se descarte al
	 * volver lo guardado, y que —si la carga falló— se guarde lo neutro sobre las
	 * ediciones reales.
	 */
	const busy = computed(() => isLoading.value || isSaving.value || loadError.value);

	/** Aplica un cambio como paso nuevo del historial. Se ignora si está ocupado. */
	function commit(next: EditSettings) {
		if (busy.value) return;
		history.value = historyPush(history.value, next);
	}

	/** Cambia un solo campo y lo empuja al historial. */
	function patch(partial: Partial<EditSettings>) {
		commit({ ...current.value, ...partial });
	}

	/** Lee los parámetros guardados de una imagen y reinicia el historial con ellos. */
	async function load(path: string): Promise<void> {
		const token = ++loadToken;
		isLoading.value = true;
		// Un intento nuevo limpia el error del anterior.
		loadError.value = false;
		try {
			const edits = await invoke<EditSettings>('get_edits', { path });
			// Una carga más nueva ya empezó: este resultado quedó viejo, no se aplica.
			if (token !== loadToken) return;
			// La baseline que se mandará al guardar es el valor crudo del backend.
			baseline.value = edits;
			const normalized = normalizeEdits(edits);
			history.value = historyInit(normalized);
			saved.value = normalized;
		} catch (error) {
			if (token !== loadToken) return;
			// Sin una baseline confiable se bloquea el editor (ver `loadError`): no se
			// adopta lo neutro como guardado, para no pisar las ediciones reales.
			loadError.value = true;
			history.value = historyInit({ ...DEFAULT_EDITS });
			saved.value = { ...DEFAULT_EDITS };
			baseline.value = { ...DEFAULT_EDITS };
			notify(t('notifications.editsLoadError').replace('{0}', String(error)), 'error');
		} finally {
			// Sólo la carga vigente baja la bandera: una vieja que vuelve tarde no
			// destraba una nueva que sigue en curso.
			if (token === loadToken) isLoading.value = false;
		}
	}

	/** Persiste los parámetros actuales. Devuelve `true` si se guardó. */
	async function save(path: string): Promise<boolean> {
		// No se guarda sin haber cargado (los parámetros serían los neutros, no los
		// de la foto) ni durante otro guardado.
		if (busy.value) return false;
		isSaving.value = true;
		try {
			// `base` es la baseline cruda del backend (lo que el editor cree que hay en
			// disco): el backend rechaza el guardado si el sidecar cambió desde
			// entonces, para no pisar un cambio de otra instancia (concurrencia
			// optimista).
			const stored = await invoke<EditSettings>('set_edits', {
				path,
				settings: normalizeEdits(current.value),
				base: baseline.value,
			});
			// El valor crudo guardado pasa a ser la baseline del próximo guardado.
			baseline.value = stored;
			const normalized = normalizeEdits(stored);
			history.value = historyInit(normalized);
			saved.value = normalized;
			return true;
		} catch (error) {
			notify(t('notifications.editsSaveError').replace('{0}', String(error)), 'error');
			return false;
		} finally {
			isSaving.value = false;
		}
	}

	function setRotation(rotation: number) {
		patch({ rotation: snapRotation(rotation) });
	}
	function turnLeft() {
		patch({ rotation: rotateLeft(current.value.rotation) });
	}
	function turnRight() {
		patch({ rotation: rotateRight(current.value.rotation) });
	}
	function setStraighten(straighten: number) {
		patch({ straighten: clampStraighten(straighten) });
	}
	function setBrightnessSlider(slider: number) {
		patch({ brightness: sliderToFactor(slider) });
	}
	function setContrastSlider(slider: number) {
		patch({ contrast: sliderToFactor(slider) });
	}
	function setSaturationSlider(slider: number) {
		patch({ saturation: sliderToFactor(slider) });
	}
	/** Alterna la auto-exposición (interruptor). */
	function toggleAutoExposure() {
		patch({ autoExposure: !current.value.autoExposure });
	}
	/** Alterna el auto-color / niveles automáticos (interruptor). */
	function toggleAutoColor() {
		patch({ autoColor: !current.value.autoColor });
	}
	/** Alterna el balance de blancos automático (interruptor). */
	function toggleWhiteBalance() {
		patch({ whiteBalance: !current.value.whiteBalance });
	}
	function setCrop(crop: CropRect | null) {
		patch({ crop: normalizeCrop(crop) });
	}
	function clearCrop() {
		patch({ crop: null });
	}
	/** Vuelve al original: descarta todas las ediciones (como paso del historial). */
	function reset() {
		commit({ ...DEFAULT_EDITS });
	}
	function undo() {
		if (busy.value) return;
		history.value = historyUndo(history.value);
	}
	function redo() {
		if (busy.value) return;
		history.value = historyRedo(history.value);
	}

	return {
		current,
		hasEdits,
		isDirty,
		isSaving,
		isLoading,
		loadError,
		busy,
		undoable,
		redoable,
		load,
		save,
		setRotation,
		turnLeft,
		turnRight,
		setStraighten,
		setBrightnessSlider,
		setContrastSlider,
		setSaturationSlider,
		toggleAutoExposure,
		toggleAutoColor,
		toggleWhiteBalance,
		setCrop,
		clearCrop,
		reset,
		undo,
		redo,
	};
}
