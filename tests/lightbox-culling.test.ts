/**
 * El culling en el visor: P/X/U marcan la foto abierta, 0–5 fijan el puntaje
 * (directo, sin alternar como el clic en la estrella) y los dos botones del
 * panel hacen lo mismo con el ratón. Escribiendo en el campo de etiquetas, las
 * teclas son del campo.
 */
import { afterEach, describe, expect, test } from 'bun:test';
import { ActionButton } from '@vasakgroup/vue-libvasak';
import { flushPromises, mount, type VueWrapper } from '@vue/test-utils';
import { nextTick } from 'vue';
import Lightbox from '@/components/Lightbox.vue';
import { useCulling } from '@/composables/useCulling';
import type { MediaItem } from '@/types/gallery';
import { argumentosDe, olvidarTodo, responderInvoke } from './dobles';

const makeItem = (id: number, extra: Partial<MediaItem> = {}): MediaItem => ({
	id,
	original_path: `/home/pato/Imágenes/item-${id}.png`,
	thumbnail_path: `/home/pato/.cache/vasak-gallery/item-${id}.png`,
	media_type: 'image',
	created_at: '2026-09-01T10:00:00Z',
	file_size: 1024,
	...extra,
});

const mounted = new Set<VueWrapper>();

afterEach(() => {
	for (const wrapper of mounted) wrapper.unmount();
	mounted.clear();
	for (const leftover of document.body.querySelectorAll('[role="dialog"]')) {
		leftover.parentElement?.remove();
	}
	useCulling().clearMarks();
	olvidarTodo();
});

async function openViewer(current: MediaItem, items: MediaItem[] = [current]) {
	responderInvoke('set_rating', undefined);
	const wrapper = mount(Lightbox, {
		props: { isOpen: true, currentItem: current, items },
		attachTo: document.body,
	});
	mounted.add(wrapper);
	await nextTick();
	return wrapper;
}

async function press(target: EventTarget, key: string) {
	const event = new KeyboardEvent('keydown', { key, bubbles: true, cancelable: true });
	target.dispatchEvent(event);
	await flushPromises();
	return event;
}

const pickButton = (w: VueWrapper) =>
	w.findAllComponents(ActionButton).find((b) => b.props('icon') === 'object-select') as VueWrapper;
const rejectButton = (w: VueWrapper) =>
	w.findAllComponents(ActionButton).find((b) => b.props('icon') === 'edit-delete') as VueWrapper;

describe('las marcas en el visor', () => {
	test('P elige la foto abierta y el botón queda apretado', async () => {
		const wrapper = await openViewer(makeItem(1));

		await press(document.body, 'p');

		expect(useCulling().markOf(1)).toBe('pick');
		expect(pickButton(wrapper).props('pressed')).toBe(true);
		expect(rejectButton(wrapper).props('pressed')).toBe(false);
	});

	test('X rechaza y una segunda X la quita', async () => {
		const wrapper = await openViewer(makeItem(1));

		await press(document.body, 'x');
		expect(useCulling().markOf(1)).toBe('reject');
		expect(rejectButton(wrapper).props('pressed')).toBe(true);

		await press(document.body, 'x');
		expect(useCulling().markOf(1)).toBeUndefined();
		expect(rejectButton(wrapper).props('pressed')).toBe(false);
	});

	test('U quita la marca', async () => {
		const wrapper = await openViewer(makeItem(1));
		await press(document.body, 'x');

		await press(document.body, 'u');

		expect(useCulling().markOf(1)).toBeUndefined();
		expect(rejectButton(wrapper).props('pressed')).toBe(false);
	});

	test('la marca es de la foto abierta: al cambiar de foto se ve la de esa', async () => {
		const a = makeItem(1);
		const b = makeItem(2);
		const wrapper = await openViewer(a, [a, b]);
		await press(document.body, 'x');

		await wrapper.setProps({ currentItem: b });

		expect(rejectButton(wrapper).props('pressed')).toBe(false);
		expect(useCulling().markOf(2)).toBeUndefined();
	});

	test('los botones del panel marcan igual que las teclas', async () => {
		const wrapper = await openViewer(makeItem(1));

		await pickButton(wrapper).trigger('click');
		expect(useCulling().markOf(1)).toBe('pick');

		await rejectButton(wrapper).trigger('click');
		expect(useCulling().markOf(1)).toBe('reject');

		await rejectButton(wrapper).trigger('click');
		expect(useCulling().markOf(1)).toBeUndefined();
	});

	test('la marca puesta en la grilla se ve en el visor (store compartido)', async () => {
		const item = makeItem(1);
		useCulling().applyMark(item, 'pick');

		const wrapper = await openViewer(item);

		expect(pickButton(wrapper).props('pressed')).toBe(true);
	});

	test('la tecla de culling cancela su acción por omisión', async () => {
		await openViewer(makeItem(1));

		expect((await press(document.body, 'p')).defaultPrevented).toBe(true);
	});
});

describe('el visor ignora las teclas de culling con modificador', () => {
	async function pressWith(key: string, init: KeyboardEventInit) {
		const event = new KeyboardEvent('keydown', { key, bubbles: true, cancelable: true, ...init });
		document.body.dispatchEvent(event);
		await flushPromises();
		return event;
	}

	test('Ctrl+X no rechaza la foto (es un atajo del sistema)', async () => {
		await openViewer(makeItem(1));

		const event = await pressWith('x', { ctrlKey: true });

		expect(useCulling().markOf(1)).toBeUndefined();
		expect(event.defaultPrevented).toBe(false);
	});

	test('Ctrl+3 no puntúa', async () => {
		await openViewer(makeItem(1));

		await pressWith('3', { ctrlKey: true });

		expect(argumentosDe('set_rating')).toHaveLength(0);
	});

	test('Meta y Alt tampoco marcan ni puntúan', async () => {
		await openViewer(makeItem(1));

		await pressWith('p', { metaKey: true });
		await pressWith('x', { altKey: true });
		await pressWith('5', { metaKey: true });

		expect(useCulling().markOf(1)).toBeUndefined();
		expect(argumentosDe('set_rating')).toHaveLength(0);
	});
});

describe('las estrellas con teclado en el visor', () => {
	test('un dígito guarda ese puntaje por set_rating', async () => {
		const wrapper = await openViewer(makeItem(1));

		await press(document.body, '3');

		expect(argumentosDe('set_rating')).toEqual([
			{ path: '/home/pato/Imágenes/item-1.png', rating: 3 },
		]);
		const avisos = (wrapper.emitted('metadata-updated') ?? []).map((e) => e[0] as MediaItem);
		expect(avisos.at(-1)).toMatchObject({ id: 1, rating: 3 });
	});

	test('fija directo: apretar el mismo número dos veces no lo quita', async () => {
		// El clic en la estrella alterna; el número no. Si alternara, la segunda
		// vez mandaría `null`.
		await openViewer(makeItem(1, { rating: 3 }));

		await press(document.body, '3');

		expect(argumentosDe('set_rating')).toEqual([
			{ path: '/home/pato/Imágenes/item-1.png', rating: 3 },
		]);
	});

	test('el 0 quita el puntaje (null)', async () => {
		await openViewer(makeItem(1, { rating: 4 }));

		await press(document.body, '0');

		expect(argumentosDe('set_rating')).toEqual([
			{ path: '/home/pato/Imágenes/item-1.png', rating: null },
		]);
	});

	test('un dígito fuera de 0–5 no guarda nada', async () => {
		await openViewer(makeItem(1));

		await press(document.body, '7');

		expect(argumentosDe('set_rating')).toHaveLength(0);
	});

	test('el 0 ya no resetea el zoom: se cancela como tecla de puntaje', async () => {
		await openViewer(makeItem(1));

		const event = await press(document.body, '0');

		expect(event.defaultPrevented).toBe(true);
		expect(argumentosDe('set_rating')).toHaveLength(1);
	});
});

describe('el culling con el foco en el campo de etiquetas', () => {
	function tagInput(): HTMLInputElement {
		const input = document.body.querySelector<HTMLInputElement>('[data-metadata-panel] input');
		if (!input) throw new Error('no hay campo de etiquetas');
		return input;
	}

	test('escribir p, x o un dígito no marca ni puntúa', async () => {
		await openViewer(makeItem(1));

		for (const key of ['p', 'x', 'u', '3']) {
			const event = await press(tagInput(), key);
			expect(event.defaultPrevented).toBe(false);
		}

		expect(useCulling().markOf(1)).toBeUndefined();
		expect(argumentosDe('set_rating')).toHaveLength(0);
	});

	test('fuera del campo la misma tecla sí marca (control)', async () => {
		await openViewer(makeItem(1));

		await press(document.body, 'p');

		expect(useCulling().markOf(1)).toBe('pick');
	});
});

describe('con el visor cerrado', () => {
	test('las teclas de culling no hacen nada', async () => {
		responderInvoke('set_rating', undefined);
		const wrapper = mount(Lightbox, {
			props: { isOpen: false, currentItem: makeItem(1), items: [makeItem(1)] },
			attachTo: document.body,
		});
		mounted.add(wrapper);

		await press(document.body, 'x');
		await press(document.body, '3');

		expect(useCulling().markOf(1)).toBeUndefined();
		expect(argumentosDe('set_rating')).toHaveLength(0);
	});
});
