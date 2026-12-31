/**
 * Las teclas de la presentación: son de la presentación salvo que el foco esté
 * en un control (un botón, el campo del intervalo) o que otro ya las haya
 * atendido. Con un botón enfocado el espacio lo activa; con el campo enfocado
 * las flechas mueven el cursor: la presentación no se las roba.
 */
import { afterEach, describe, expect, test } from 'bun:test';
import { flushPromises, mount, type VueWrapper } from '@vue/test-utils';
import Slideshow from '@/components/Slideshow.vue';
import type { MediaItem } from '@/types/gallery';
import { olvidarTodo } from './dobles';

let wrapper: VueWrapper | null = null;

afterEach(() => {
	wrapper?.unmount();
	wrapper = null;
	for (const leftover of document.body.querySelectorAll('[role="dialog"]')) {
		leftover.parentElement?.remove();
	}
	olvidarTodo();
});

const photo = (id: number): MediaItem => ({
	id,
	original_path: `/fotos/${id}.jpg`,
	thumbnail_path: `/cache/${id}.jpg`,
	media_type: 'image',
	created_at: '2026-09-20T00:00:00Z',
	file_size: 1,
});

/** Presentación abierta, quieta, con tres fotos, en la primera. */
async function abierta() {
	wrapper = mount(Slideshow, {
		props: { isOpen: true, items: [photo(1), photo(2), photo(3)], autoplay: false },
		attachTo: document.body,
	});
	await flushPromises();
	return wrapper;
}

const counter = () => document.body.querySelector('[data-counter]')?.textContent?.replace(/\s+/g, ' ').trim();
const controls = () => document.body.querySelector('[data-controls]') as HTMLElement;
const dialogButtons = () => [...document.body.querySelectorAll('[role="dialog"] button')] as HTMLElement[];
const closeButton = () => dialogButtons()[0] as HTMLElement;

/** Una tecla que llega a `window` desde `target`, como la que burbujea del foco real. */
async function press(key: string, target: Element) {
	const event = new KeyboardEvent('keydown', { key, bubbles: true, cancelable: true });
	target.dispatchEvent(event);
	await flushPromises();
	return event;
}

describe('las teclas de la presentación', () => {
	test('con el foco en el fondo, las flechas van a mano y el espacio lo atiende la presentación', async () => {
		await abierta();
		expect(counter()).toBe('1 / 3');

		await press('ArrowRight', document.body);
		expect(counter()).toBe('2 / 3');

		await press('ArrowLeft', document.body);
		expect(counter()).toBe('1 / 3');

		// El espacio sí es de la presentación: la atiende y previene el desplazamiento.
		const space = await press(' ', document.body);
		expect(space.defaultPrevented).toBe(true);
	});

	test('con el foco en un botón, la flecha derecha no cambia de foto', async () => {
		await abierta();

		const event = await press('ArrowRight', closeButton());

		expect(counter()).toBe('1 / 3');
		expect(event.defaultPrevented).toBe(false);
	});

	test('con el foco en un botón, el espacio no se lo roba la presentación', async () => {
		await abierta();

		const event = await press(' ', closeButton());

		// El espacio sigue siendo del botón: no se previene ni se arranca la reproducción.
		expect(event.defaultPrevented).toBe(false);
		expect(wrapper?.emitted('close')).toBeUndefined();
	});

	test('con el foco en el campo del intervalo, las flechas no cambian de foto', async () => {
		await abierta();
		const input = controls().querySelector('input') as HTMLInputElement;
		expect(input).not.toBeNull();

		const event = await press('ArrowRight', input);

		expect(counter()).toBe('1 / 3');
		expect(event.defaultPrevented).toBe(false);
	});

	test('con el foco en un icono adentro de un botón tampoco', async () => {
		await abierta();
		const inner = document.createElement('span');
		closeButton().appendChild(inner);

		await press('ArrowRight', inner);

		expect(counter()).toBe('1 / 3');
	});

	test('si otro control ya atendió la tecla (defaultPrevented), la presentación no actúa', async () => {
		await abierta();
		const prevenir = (e: Event) => e.preventDefault();
		document.body.addEventListener('keydown', prevenir);
		try {
			await press('ArrowRight', document.body);
		} finally {
			document.body.removeEventListener('keydown', prevenir);
		}

		expect(counter()).toBe('1 / 3');
	});
});
