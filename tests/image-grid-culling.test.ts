/**
 * El teclado de la grilla: las flechas mueven el foco real, P/X/U marcan la foto
 * enfocada y 0–5 la puntúan por el `set_rating` de siempre. Enter abre el visor
 * una sola vez (lo atiende el `<button>` nativo, no la grilla).
 *
 * Las columnas se miden del `grid-template-columns` resuelto, que happy-dom no
 * calcula: por eso acá se prueban los movimientos de a uno y los extremos; la
 * aritmética de arriba/abajo vive en `nextGridIndex` y se prueba aparte.
 */
import { afterEach, describe, expect, test } from 'bun:test';
import { flushPromises, mount, type VueWrapper } from '@vue/test-utils';
import ImageGrid from '@/components/ImageGrid.vue';
import MediaCard from '@/components/ui/MediaCard.vue';
import { useCulling } from '@/composables/useCulling';
import type { MediaItem } from '@/types/gallery';
import { argumentosDe, olvidarTodo, responderInvoke } from './dobles';

const mounted = new Set<VueWrapper>();

afterEach(() => {
	for (const wrapper of mounted) wrapper.unmount();
	mounted.clear();
	useCulling().clearMarks();
	olvidarTodo();
});

const photo = (id: number, extra: Partial<MediaItem> = {}): MediaItem => ({
	id,
	original_path: `/fotos/${id}.jpg`,
	thumbnail_path: `/cache/${id}.jpg`,
	media_type: 'image',
	created_at: '2026-09-20T00:00:00Z',
	file_size: 1,
	...extra,
});

async function mountGrid(items: MediaItem[] = [photo(1), photo(2), photo(3)]) {
	responderInvoke('search_media', items);
	responderInvoke('set_rating', undefined);
	const wrapper = mount(ImageGrid, { props: { autoScan: false }, attachTo: document.body });
	mounted.add(wrapper);
	await flushPromises();
	return wrapper;
}

const card = (wrapper: VueWrapper, id: number) => wrapper.find(`button[data-media-id="${id}"]`);
const cardEl = (id: number) =>
	document.body.querySelector<HTMLElement>(`button[data-media-id="${id}"]`) as HTMLElement;

/** Aprieta una tecla sobre la tarjeta `id`, como llega del teclado real: con foco y burbujeando. */
async function press(id: number, key: string, init: KeyboardEventInit = {}) {
	const el = cardEl(id);
	el.focus();
	const event = new KeyboardEvent('keydown', { key, bubbles: true, cancelable: true, ...init });
	el.dispatchEvent(event);
	await flushPromises();
	return event;
}

const cardOf = (wrapper: VueWrapper, id: number) =>
	wrapper.findAllComponents(MediaCard).find((c) => c.props('item').id === id) as VueWrapper;

describe('la grilla con teclado: foco', () => {
	test('la flecha derecha pasa el foco a la tarjeta siguiente y le pone el anillo', async () => {
		const wrapper = await mountGrid();

		await press(1, 'ArrowRight');

		expect(document.activeElement).toBe(cardEl(2));
		expect(cardOf(wrapper, 2).props('focused')).toBe(true);
		expect(cardOf(wrapper, 1).props('focused')).toBe(false);
		expect(card(wrapper, 2).classes()).toContain('ring-ui-focus');
	});

	test('la flecha izquierda vuelve, y en el borde no se sale', async () => {
		await mountGrid();

		await press(2, 'ArrowLeft');
		expect(document.activeElement).toBe(cardEl(1));

		await press(1, 'ArrowLeft');
		expect(document.activeElement).toBe(cardEl(1));
	});

	test('End va a la última y Home a la primera', async () => {
		await mountGrid();

		await press(1, 'End');
		expect(document.activeElement).toBe(cardEl(3));

		await press(3, 'Home');
		expect(document.activeElement).toBe(cardEl(1));
	});

	test('las flechas cancelan el desplazamiento de la página', async () => {
		await mountGrid();

		const event = await press(1, 'ArrowRight');

		expect(event.defaultPrevented).toBe(true);
	});

	test('enfocar una tarjeta con el ratón la hace la de partida del teclado', async () => {
		const wrapper = await mountGrid();

		cardEl(2).focus();
		await flushPromises();

		expect(cardOf(wrapper, 2).props('focused')).toBe(true);
	});
});

describe('la grilla con teclado: marcas', () => {
	test('P elige la foto enfocada y se ve en su tarjeta', async () => {
		const wrapper = await mountGrid();

		await press(2, 'p');

		expect(cardOf(wrapper, 2).props('mark')).toBe('pick');
		expect(cardOf(wrapper, 1).props('mark')).toBeUndefined();
		expect(useCulling().markOf(2)).toBe('pick');
	});

	test('X rechaza y una segunda X la des-rechaza', async () => {
		const wrapper = await mountGrid();

		await press(2, 'x');
		expect(cardOf(wrapper, 2).props('mark')).toBe('reject');

		await press(2, 'X');
		expect(cardOf(wrapper, 2).props('mark')).toBeUndefined();
	});

	test('U quita la marca', async () => {
		const wrapper = await mountGrid();
		await press(2, 'x');

		await press(2, 'u');

		expect(cardOf(wrapper, 2).props('mark')).toBeUndefined();
	});

	test('la marca actúa sobre la foto enfocada, no sobre otra', async () => {
		const wrapper = await mountGrid();

		await press(1, 'ArrowRight');
		await press(2, 'x');

		expect(cardOf(wrapper, 2).props('mark')).toBe('reject');
		expect(cardOf(wrapper, 1).props('mark')).toBeUndefined();
		expect(useCulling().rejectedPaths()).toEqual(['/fotos/2.jpg']);
	});

	test('con Ctrl apretada no marca (atajos del sistema)', async () => {
		await mountGrid();

		await press(1, 'p', { ctrlKey: true });

		expect(useCulling().markOf(1)).toBeUndefined();
	});

	test('con el foco en un campo de texto no marca', async () => {
		await mountGrid();
		const campo = document.createElement('input');
		document.body.appendChild(campo);
		campo.focus();

		campo.dispatchEvent(new KeyboardEvent('keydown', { key: 'x', bubbles: true, cancelable: true }));
		await flushPromises();
		campo.remove();

		expect(useCulling().rejectCount.value).toBe(0);
	});

	test('una tecla que no es del culling no marca ni cancela', async () => {
		await mountGrid();

		const event = await press(1, 'a');

		expect(event.defaultPrevented).toBe(false);
		expect(useCulling().pickCount.value + useCulling().rejectCount.value).toBe(0);
	});
});

describe('la grilla con teclado: estrellas', () => {
	test('un dígito guarda ese puntaje por set_rating y lo refleja en la tarjeta', async () => {
		const wrapper = await mountGrid();

		await press(2, '3');

		expect(argumentosDe('set_rating')).toEqual([{ path: '/fotos/2.jpg', rating: 3 }]);
		expect(cardOf(wrapper, 2).props('item').rating).toBe(3);
	});

	test('cada dígito de 1 a 5 manda su valor', async () => {
		await mountGrid();

		for (const value of [1, 2, 3, 4, 5]) await press(1, String(value));

		expect(argumentosDe('set_rating').map((a) => (a as { rating: number }).rating)).toEqual([
			1, 2, 3, 4, 5,
		]);
	});

	test('puntuar avisa al padre con la foto y el puntaje nuevo (metadata-updated)', async () => {
		const wrapper = await mountGrid();

		await press(2, '4');

		const eventos = wrapper.emitted('metadata-updated') ?? [];
		expect(eventos).toHaveLength(1);
		expect(eventos[0]?.[0]).toMatchObject({ id: 2, rating: 4 });
	});

	test('quitar el puntaje con 0 también avisa, con rating null', async () => {
		const wrapper = await mountGrid([photo(1, { rating: 4 })]);

		await press(1, '0');

		expect(wrapper.emitted('metadata-updated')?.[0]?.[0]).toMatchObject({ id: 1, rating: null });
	});

	test('si el guardado falla no avisa al padre', async () => {
		const wrapper = await mountGrid();
		responderInvoke('set_rating', new Error('sin permiso'));

		await press(1, '4');

		expect(wrapper.emitted('metadata-updated')).toBeUndefined();
	});

	test('el 0 quita el puntaje (rating null)', async () => {
		const wrapper = await mountGrid([photo(1, { rating: 4 })]);

		await press(1, '0');

		expect(argumentosDe('set_rating')).toEqual([{ path: '/fotos/1.jpg', rating: null }]);
		expect(cardOf(wrapper, 1).props('item').rating).toBeNull();
	});

	test('un dígito fuera de 0–5 no guarda nada', async () => {
		await mountGrid();

		await press(1, '6');

		expect(argumentosDe('set_rating')).toHaveLength(0);
	});

	test('si el guardado falla, la tarjeta no cambia el puntaje', async () => {
		const wrapper = await mountGrid();
		responderInvoke('set_rating', new Error('sin permiso'));

		await press(1, '4');

		expect(cardOf(wrapper, 1).props('item').rating).toBeUndefined();
	});
});

describe('la grilla con teclado: Enter', () => {
	test('Enter sobre la tarjeta abre el visor una sola vez', async () => {
		const wrapper = await mountGrid();

		// El `<button>` nativo convierte Enter en un clic; happy-dom no, así que se
		// emite ese clic y se comprueba que el teclado de la grilla no suma otro.
		const event = await press(2, 'Enter');
		await card(wrapper, 2).trigger('click');

		expect(event.defaultPrevented).toBe(false);
		expect(wrapper.emitted('image-clicked')).toHaveLength(1);
		expect(wrapper.emitted('image-clicked')?.[0]?.[0]).toMatchObject({ item: { id: 2 } });
	});

	test('Espacio tampoco se cancela: lo atiende el botón', async () => {
		await mountGrid();

		const event = await press(1, ' ');

		expect(event.defaultPrevented).toBe(false);
	});
});
