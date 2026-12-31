import { computed, ref } from 'vue';
import type { MediaItem } from '@/types/gallery';

/**
 * La presentación a pantalla completa (slideshow): recorre una secuencia de
 * **imágenes** sola (avance automático con un intervalo configurable) o a mano
 * (adelante/atrás), con fundido entre una y otra.
 *
 * La lógica vive acá, separada del componente, para poder probarla sin montar
 * nada: el intervalo y el estado del avance (avanza, se pausa, se reanuda,
 * envuelve o para al final), el avance manual y sus límites, y el armado de la
 * secuencia desde la fuente (el álbum, la carpeta o lo que esté seleccionado).
 * El `.vue` sólo dibuja lo que este controlador decide.
 *
 * Los **videos quedan afuera** de la secuencia a propósito: intercalar clips
 * arrastra decodificación y temporización propias (el issue los pone como «si se
 * puede») y se difiere a un follow-up. Hasta entonces la presentación es de
 * imágenes, y el fundido es entre imágenes.
 */

/** Intervalo por omisión entre imágenes, en milisegundos. */
export const DEFAULT_SLIDESHOW_INTERVAL_MS = 4000;
/** El intervalo más corto que se puede elegir (1 s): menos no da tiempo a mirar. */
export const MIN_SLIDESHOW_INTERVAL_MS = 1000;
/** El intervalo más largo (30 s). */
export const MAX_SLIDESHOW_INTERVAL_MS = 30000;

/**
 * Acota el intervalo al rango permitido. Un valor que no es un número finito
 * (un campo vacío, un `NaN`) cae al de fábrica en vez de romper el temporizador.
 */
export function clampInterval(ms: number): number {
	if (!Number.isFinite(ms)) return DEFAULT_SLIDESHOW_INTERVAL_MS;
	return Math.min(MAX_SLIDESHOW_INTERVAL_MS, Math.max(MIN_SLIDESHOW_INTERVAL_MS, Math.round(ms)));
}

/**
 * La secuencia de la presentación según la fuente.
 *
 * Si hay una selección (uno o más ids) se presentan **sólo las elegidas**; sin
 * selección, todo lo que se ve (el álbum, la carpeta o el filtro). En los dos
 * casos manda el orden de `items`: la selección filtra, nunca reordena. Y en los
 * dos casos se quedan **sólo las imágenes** —los videos se difieren—, así que una
 * fuente de puros videos da una secuencia vacía (el que la invoca avisa y no abre
 * la presentación).
 */
export function buildSlideshowSequence(
	items: readonly MediaItem[],
	selectedIds?: Iterable<number>
): MediaItem[] {
	const ids = selectedIds ? new Set(selectedIds) : null;
	const base = ids && ids.size > 0 ? items.filter((item) => ids.has(item.id)) : items;
	return base.filter((item) => item.media_type === 'image');
}

/** El resultado de un avance automático: a qué índice ir y si hay que parar. */
export interface AutoAdvance {
	/** El índice de la próxima imagen. */
	index: number;
	/** `true` si estábamos en la última y no hay bucle: la presentación se detiene. */
	stopped: boolean;
}

/**
 * El índice que sigue en el **avance automático**. Al llegar al final vuelve al
 * principio si `loop`, o se queda en la última y marca `stopped` si no. Con una
 * secuencia vacía o de una sola imagen no hay a dónde avanzar: `stopped`.
 */
export function advanceAuto(current: number, length: number, loop: boolean): AutoAdvance {
	if (length <= 1) return { index: Math.max(0, Math.min(current, length - 1)), stopped: true };
	if (current >= length - 1) {
		return loop ? { index: 0, stopped: false } : { index: length - 1, stopped: true };
	}
	return { index: current + 1, stopped: false };
}

/**
 * El índice que resulta de mover `delta` pasos **a mano** (−1 atrás, +1
 * adelante). Con `loop` envuelve por los dos extremos; sin `loop` se queda en el
 * borde. El avance manual nunca detiene la presentación: sólo cambia de imagen.
 */
export function stepIndex(current: number, delta: number, length: number, loop: boolean): number {
	if (length <= 0) return 0;
	const next = current + delta;
	if (loop) return ((next % length) + length) % length;
	return Math.min(length - 1, Math.max(0, next));
}

/** Lo que se le pasa al controlador. */
export interface SlideshowOptions {
	/** La secuencia a presentar (reactiva): la provee la vista ya armada. */
	items: () => readonly MediaItem[];
	/** Intervalo inicial en milisegundos; se acota al rango. */
	intervalMs?: number;
	/** Si al llegar al final vuelve a empezar. Por omisión, sí. */
	loop?: boolean;
}

/**
 * El controlador de la presentación. No usa ganchos de ciclo de vida ni toca el
 * DOM: el componente lo arranca al abrir, lo corta al cerrar (`stop`) y dibuja
 * `current`; la prueba lo maneja llamando a sus métodos. El temporizador real lo
 * programa `play`; `tick` es un paso suelto, público para poder probar el avance
 * sin esperar reloj.
 */
export function useSlideshow(options: SlideshowOptions) {
	const index = ref(0);
	const playing = ref(false);
	const intervalMs = ref(clampInterval(options.intervalMs ?? DEFAULT_SLIDESHOW_INTERVAL_MS));
	const loop = ref(options.loop ?? true);
	let timer: ReturnType<typeof setInterval> | undefined;

	const length = computed(() => options.items().length);
	/** La imagen abierta, o `null` si la secuencia quedó vacía. */
	const current = computed<MediaItem | null>(() => options.items()[index.value] ?? null);
	const atStart = computed(() => index.value <= 0);
	const atEnd = computed(() => index.value >= length.value - 1);

	function clear() {
		if (timer !== undefined) {
			clearInterval(timer);
			timer = undefined;
		}
	}

	function schedule() {
		clear();
		// Sin al menos dos imágenes no hay nada que programar.
		if (playing.value && length.value > 1) {
			timer = setInterval(tick, intervalMs.value);
		}
	}

	/** Un paso del avance automático. Público para probarlo sin temporizador. */
	function tick() {
		const result = advanceAuto(index.value, length.value, loop.value);
		if (result.stopped) {
			pause();
			return;
		}
		index.value = result.index;
	}

	/** Lleva el índice a `start` (acotado) sin arrancar el reproductor. */
	function goTo(start: number) {
		const total = length.value;
		index.value = total <= 0 ? 0 : Math.min(total - 1, Math.max(0, Math.trunc(start)));
	}

	/** Arranca la presentación desde `start` (por omisión, donde esté). */
	function play(start?: number) {
		if (start !== undefined) goTo(start);
		// Con una sola imagen no hay presentación: se muestra, pero no corre.
		if (length.value <= 1) return;
		playing.value = true;
		schedule();
	}

	/** Pausa el avance automático; la imagen actual queda a la vista. */
	function pause() {
		playing.value = false;
		clear();
	}

	function toggle() {
		if (playing.value) pause();
		else play();
	}

	/** Avance manual. No detiene la presentación; reinicia el reloj del intervalo. */
	function step(delta: number) {
		if (length.value === 0) return;
		index.value = stepIndex(index.value, delta, length.value, loop.value);
		// Tras un salto a mano, la imagen nueva merece el intervalo entero.
		if (playing.value) schedule();
	}

	function next() {
		step(1);
	}

	function prev() {
		step(-1);
	}

	/** Corta la presentación del todo (al cerrar el visor). */
	function stop() {
		pause();
	}

	/** Cambia el intervalo (acotado) y reprograma el reloj si está corriendo. */
	function setIntervalMs(ms: number) {
		intervalMs.value = clampInterval(ms);
		if (playing.value) schedule();
	}

	return {
		index,
		current,
		length,
		playing,
		intervalMs,
		loop,
		atStart,
		atEnd,
		play,
		pause,
		toggle,
		tick,
		next,
		prev,
		stop,
		goTo,
		setIntervalMs,
	};
}
