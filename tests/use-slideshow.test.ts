/**
 * La presentación a pantalla completa (slideshow): el intervalo, el avance
 * automático (avanza, se pausa, se reanuda, envuelve o para al final), el avance
 * manual y sus límites, y el armado de la secuencia desde la fuente.
 *
 * Las puras se prueban solas; el controlador se maneja llamando a sus métodos
 * (sin esperar reloj) y cada caso lo corta al salir para no dejar el
 * `setInterval` real colgado.
 */

import { afterEach, describe, expect, test } from 'bun:test';
import {
	advanceAuto,
	buildSlideshowSequence,
	clampInterval,
	DEFAULT_SLIDESHOW_INTERVAL_MS,
	MAX_SLIDESHOW_INTERVAL_MS,
	MIN_SLIDESHOW_INTERVAL_MS,
	stepIndex,
	useSlideshow,
} from '@/composables/useSlideshow';
import type { MediaItem } from '@/types/gallery';

const media = (id: number, media_type: 'image' | 'video' = 'image'): MediaItem => ({
	id,
	original_path: `/fotos/${id}`,
	thumbnail_path: `/cache/${id}.jpg`,
	media_type,
	created_at: '2026-09-20T00:00:00Z',
	file_size: 1,
});

const images = (n: number): MediaItem[] => Array.from({ length: n }, (_, i) => media(i + 1));

const activos: Array<{ stop: () => void }> = [];
function crear(items: MediaItem[], opts: { intervalMs?: number; loop?: boolean } = {}) {
	const s = useSlideshow({ items: () => items, ...opts });
	activos.push(s);
	return s;
}

afterEach(() => {
	for (const s of activos.splice(0)) s.stop();
});

describe('clampInterval', () => {
	test('deja pasar un valor dentro del rango', () => {
		expect(clampInterval(2500)).toBe(2500);
		expect(clampInterval(MIN_SLIDESHOW_INTERVAL_MS)).toBe(1000);
		expect(clampInterval(MAX_SLIDESHOW_INTERVAL_MS)).toBe(30000);
	});

	test('acota por abajo y por arriba', () => {
		expect(clampInterval(10)).toBe(1000);
		expect(clampInterval(-5)).toBe(1000);
		expect(clampInterval(100000)).toBe(30000);
	});

	test('un valor no finito cae al de fábrica', () => {
		expect(clampInterval(Number.NaN)).toBe(DEFAULT_SLIDESHOW_INTERVAL_MS);
		expect(clampInterval(Number.POSITIVE_INFINITY)).toBe(4000);
		expect(clampInterval(Number.NEGATIVE_INFINITY)).toBe(4000);
	});

	test('redondea los decimales', () => {
		expect(clampInterval(2500.6)).toBe(2501);
		expect(clampInterval(2500.4)).toBe(2500);
	});
});

describe('buildSlideshowSequence', () => {
	const fuente = [media(1), media(2), media(3), media(4)];

	test('sin selección presenta todo', () => {
		expect(buildSlideshowSequence(fuente).map((i) => i.id)).toEqual([1, 2, 3, 4]);
		expect(buildSlideshowSequence(fuente, []).map((i) => i.id)).toEqual([1, 2, 3, 4]);
		expect(buildSlideshowSequence(fuente, new Set()).map((i) => i.id)).toEqual([1, 2, 3, 4]);
	});

	test('con selección presenta sólo las elegidas', () => {
		expect(buildSlideshowSequence(fuente, [2, 4]).map((i) => i.id)).toEqual([2, 4]);
	});

	test('la selección filtra pero no reordena', () => {
		expect(buildSlideshowSequence(fuente, [4, 1, 3]).map((i) => i.id)).toEqual([1, 3, 4]);
	});

	test('una selección con ids que no existen da una secuencia vacía', () => {
		expect(buildSlideshowSequence(fuente, [99])).toEqual([]);
	});

	test('los videos quedan afuera, con y sin selección', () => {
		const mezcla = [media(1), media(2, 'video'), media(3), media(4, 'video')];
		expect(buildSlideshowSequence(mezcla).map((i) => i.id)).toEqual([1, 3]);
		expect(buildSlideshowSequence(mezcla, [2, 3, 4]).map((i) => i.id)).toEqual([3]);
	});

	test('una fuente de puros videos da una secuencia vacía', () => {
		const videos = [media(1, 'video'), media(2, 'video')];
		expect(buildSlideshowSequence(videos)).toEqual([]);
		expect(buildSlideshowSequence(videos, [1])).toEqual([]);
	});

	test('acepta cualquier iterable de ids', () => {
		expect(buildSlideshowSequence(fuente, new Set([3])).map((i) => i.id)).toEqual([3]);
	});
});

describe('advanceAuto', () => {
	test('en el medio avanza uno', () => {
		expect(advanceAuto(0, 5, true)).toEqual({ index: 1, stopped: false });
		expect(advanceAuto(2, 5, false)).toEqual({ index: 3, stopped: false });
	});

	test('en la última con bucle envuelve a la primera y sigue', () => {
		expect(advanceAuto(4, 5, true)).toEqual({ index: 0, stopped: false });
	});

	test('en la última sin bucle se queda y para', () => {
		expect(advanceAuto(4, 5, false)).toEqual({ index: 4, stopped: true });
	});

	test('con una sola imagen o ninguna no hay a dónde avanzar', () => {
		expect(advanceAuto(0, 1, true).stopped).toBe(true);
		expect(advanceAuto(0, 1, false).stopped).toBe(true);
		expect(advanceAuto(0, 0, true).stopped).toBe(true);
		expect(advanceAuto(0, 1, true).index).toBe(0);
		expect(advanceAuto(0, 0, true).index).toBe(0);
	});
});

describe('stepIndex', () => {
	test('adelante y atrás en el medio', () => {
		expect(stepIndex(2, 1, 5, false)).toBe(3);
		expect(stepIndex(2, -1, 5, false)).toBe(1);
		expect(stepIndex(2, 1, 5, true)).toBe(3);
	});

	test('con bucle envuelve por los dos extremos', () => {
		expect(stepIndex(4, 1, 5, true)).toBe(0);
		expect(stepIndex(0, -1, 5, true)).toBe(4);
		expect(stepIndex(0, -6, 5, true)).toBe(4);
	});

	test('sin bucle se clava en los bordes', () => {
		expect(stepIndex(4, 1, 5, false)).toBe(4);
		expect(stepIndex(0, -1, 5, false)).toBe(0);
		expect(stepIndex(3, 10, 5, false)).toBe(4);
		expect(stepIndex(1, -10, 5, false)).toBe(0);
	});

	test('una secuencia vacía da 0', () => {
		expect(stepIndex(3, 1, 0, true)).toBe(0);
		expect(stepIndex(3, 1, 0, false)).toBe(0);
	});
});

describe('useSlideshow', () => {
	test('arranca en la primera, pausada, con los valores de fábrica', () => {
		const s = crear(images(3));
		expect(s.index.value).toBe(0);
		expect(s.playing.value).toBe(false);
		expect(s.intervalMs.value).toBe(4000);
		expect(s.loop.value).toBe(true);
		expect(s.length.value).toBe(3);
		expect(s.current.value?.id).toBe(1);
		expect(s.atStart.value).toBe(true);
		expect(s.atEnd.value).toBe(false);
	});

	test('el intervalo inicial se acota', () => {
		expect(crear(images(3), { intervalMs: 50 }).intervalMs.value).toBe(1000);
		expect(crear(images(3), { intervalMs: 2000 }).intervalMs.value).toBe(2000);
	});

	test('current es null con la secuencia vacía', () => {
		const s = crear([]);
		expect(s.current.value).toBeNull();
		expect(s.length.value).toBe(0);
	});

	test('play pone playing en true', () => {
		const s = crear(images(3));
		s.play();
		expect(s.playing.value).toBe(true);
	});

	test('con una sola imagen play no arranca', () => {
		const s = crear(images(1));
		s.play();
		expect(s.playing.value).toBe(false);
	});

	test('con la secuencia vacía play no arranca', () => {
		const s = crear([]);
		s.play();
		expect(s.playing.value).toBe(false);
	});

	test('play(n) arranca desde n', () => {
		const s = crear(images(5));
		s.play(3);
		expect(s.index.value).toBe(3);
		expect(s.playing.value).toBe(true);
	});

	test('tick avanza el índice', () => {
		const s = crear(images(3));
		s.play();
		s.tick();
		expect(s.index.value).toBe(1);
		expect(s.current.value?.id).toBe(2);
		expect(s.playing.value).toBe(true);
	});

	test('sin bucle, al llegar al final tick pausa y deja el índice en la última', () => {
		const s = crear(images(3), { loop: false });
		s.play(2);
		s.tick();
		expect(s.playing.value).toBe(false);
		expect(s.index.value).toBe(2);
		expect(s.atEnd.value).toBe(true);
	});

	test('con bucle, tick envuelve a la primera y sigue reproduciendo', () => {
		const s = crear(images(3), { loop: true });
		s.play(2);
		s.tick();
		expect(s.index.value).toBe(0);
		expect(s.playing.value).toBe(true);
	});

	test('recorre toda la secuencia sin bucle y se detiene en la última', () => {
		const s = crear(images(3), { loop: false });
		s.play();
		s.tick();
		s.tick();
		expect(s.index.value).toBe(2);
		expect(s.playing.value).toBe(true);
		s.tick();
		expect(s.index.value).toBe(2);
		expect(s.playing.value).toBe(false);
	});

	test('pause y toggle alternan, y se reanuda desde donde estaba', () => {
		const s = crear(images(4));
		s.play();
		s.tick();
		s.pause();
		expect(s.playing.value).toBe(false);
		expect(s.index.value).toBe(1);
		s.toggle();
		expect(s.playing.value).toBe(true);
		expect(s.index.value).toBe(1);
		s.toggle();
		expect(s.playing.value).toBe(false);
	});

	test('stop corta la reproducción', () => {
		const s = crear(images(3));
		s.play();
		s.stop();
		expect(s.playing.value).toBe(false);
	});

	test('next y prev mueven el índice sin tocar playing', () => {
		const s = crear(images(4));
		s.next();
		expect(s.index.value).toBe(1);
		expect(s.playing.value).toBe(false);
		s.play();
		s.next();
		expect(s.index.value).toBe(2);
		expect(s.playing.value).toBe(true);
		s.prev();
		expect(s.index.value).toBe(1);
		expect(s.playing.value).toBe(true);
	});

	test('con bucle next y prev envuelven', () => {
		const s = crear(images(3), { loop: true });
		s.prev();
		expect(s.index.value).toBe(2);
		s.next();
		expect(s.index.value).toBe(0);
	});

	test('sin bucle next y prev se quedan en el borde', () => {
		const s = crear(images(3), { loop: false });
		s.prev();
		expect(s.index.value).toBe(0);
		s.goTo(2);
		s.next();
		expect(s.index.value).toBe(2);
	});

	test('next y prev con la secuencia vacía no rompen', () => {
		const s = crear([]);
		s.next();
		s.prev();
		expect(s.index.value).toBe(0);
	});

	test('goTo acota y no toca playing', () => {
		const s = crear(images(4));
		s.goTo(99);
		expect(s.index.value).toBe(3);
		s.goTo(-5);
		expect(s.index.value).toBe(0);
		s.goTo(2);
		expect(s.index.value).toBe(2);
		expect(s.playing.value).toBe(false);
		s.play();
		s.goTo(1);
		expect(s.playing.value).toBe(true);
	});

	test('goTo con la secuencia vacía deja 0', () => {
		const s = crear([]);
		s.goTo(3);
		expect(s.index.value).toBe(0);
	});

	test('atStart y atEnd siguen al índice', () => {
		const s = crear(images(3));
		s.goTo(1);
		expect(s.atStart.value).toBe(false);
		expect(s.atEnd.value).toBe(false);
		s.goTo(2);
		expect(s.atEnd.value).toBe(true);
	});

	test('setIntervalMs acota', () => {
		const s = crear(images(3));
		s.setIntervalMs(100000);
		expect(s.intervalMs.value).toBe(30000);
		s.setIntervalMs(1);
		expect(s.intervalMs.value).toBe(1000);
		s.setIntervalMs(Number.NaN);
		expect(s.intervalMs.value).toBe(4000);
		s.setIntervalMs(7000);
		expect(s.intervalMs.value).toBe(7000);
	});

	test('setIntervalMs mientras reproduce no la detiene', () => {
		const s = crear(images(3));
		s.play();
		s.setIntervalMs(2000);
		expect(s.playing.value).toBe(true);
		expect(s.intervalMs.value).toBe(2000);
	});
});
