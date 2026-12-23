/**
 * La búsqueda unificada con autocompletado de la vista (#85): lo que se ve y lo
 * que se manda al elegir una sugerencia, con el teclado y al tocar afuera.
 *
 * El rebote de 200 ms es de la vista, no del campo: se maneja con el reloj
 * falso, sin dormir. El backend se responde en el borde de `invoke`.
 */

import { afterEach, beforeEach, describe, expect, jest, test } from 'bun:test';
import { SearchField } from '@vasakgroup/vue-libvasak';
import { flushPromises, mount, type VueWrapper } from '@vue/test-utils';
import { createMemoryHistory, createRouter } from 'vue-router';
import type { MediaItem } from '@/types/gallery';
import GalleryView from '@/views/GalleryView.vue';
import { argumentosDe, diferirInvoke, olvidarTodo, responderInvoke } from './dobles';

let wrapper: VueWrapper | null = null;

const anItem: MediaItem = {
	id: 1,
	original_path: '/home/pato/Imágenes/a.jpg',
	thumbnail_path: '/home/pato/.cache/vasak-gallery/a.jpg',
	media_type: 'image',
	created_at: '2026-09-20T00:00:00Z',
	file_size: 1024,
};

beforeEach(() => {
	jest.useFakeTimers();
});

afterEach(() => {
	wrapper?.unmount();
	wrapper = null;
	olvidarTodo();
	jest.useRealTimers();
});

async function mountView() {
	const empty = { render: () => null };
	const router = createRouter({
		history: createMemoryHistory(),
		routes: [{ path: '/', name: 'gallery', component: empty }],
	});
	await router.push({ name: 'gallery' });
	await router.isReady();
	responderInvoke('scan_media', new Promise(() => {}));
	responderInvoke('search_media', [anItem]);
	responderInvoke('search_suggestions', ['viaje|japón|tokio', 'tokio-2']);
	const view = mount(GalleryView, { global: { plugins: [router] }, attachTo: document.body });
	await flushPromises();
	return view;
}

/** Escribe en el campo y deja correr el rebote hasta que llegan las sugerencias. */
async function escribir(view: VueWrapper, texto: string) {
	view.findComponent(SearchField).vm.$emit('update:modelValue', texto);
	jest.advanceTimersByTime(200);
	await flushPromises();
}

const opciones = (view: VueWrapper) => view.findAll('[role="option"]');
const filtros = () => argumentosDe('search_media').map((a) => (a as { filter: Record<string, unknown> }).filter);
const ultimoFiltro = () => filtros().at(-1) ?? {};
const campo = (view: VueWrapper) => view.findComponent(SearchField);

describe('las sugerencias aparecen al escribir', () => {
	test('con el texto pide al backend las etiquetas por prefijo, con tope, y las lista', async () => {
		wrapper = await mountView();

		await escribir(wrapper, 'tok');

		expect(argumentosDe('search_suggestions')).toEqual([{ prefix: 'tok', limit: 8 }]);
		const textos = opciones(wrapper).map((o) => o.text());
		expect(textos[0]).toContain('tokio');
		expect(textos[0]).toContain('viaje|japón|tokio');
		expect(campo(wrapper).props('expanded')).toBe(true);
	});

	test('antes de que pase el rebote no pregunta ni abre la lista', async () => {
		wrapper = await mountView();

		wrapper.findComponent(SearchField).vm.$emit('update:modelValue', 'tok');
		jest.advanceTimersByTime(199);
		await flushPromises();

		expect(argumentosDe('search_suggestions')).toEqual([]);
		expect(opciones(wrapper)).toHaveLength(0);
	});

	test('un texto en blanco no pregunta y deja la lista cerrada', async () => {
		wrapper = await mountView();

		await escribir(wrapper, '   ');

		expect(argumentosDe('search_suggestions')).toEqual([]);
		expect(opciones(wrapper)).toHaveLength(0);
	});

	test('si el backend falla siguen las sugerencias de tipo', async () => {
		wrapper = await mountView();
		responderInvoke('search_suggestions', new Error('sin base'));

		// Con la clave por texto, «views.gallery.filterImages» es prefijo de sí misma.
		await escribir(wrapper, 'views.gallery.filterImages');

		const textos = opciones(wrapper).map((o) => o.text());
		expect(textos).toHaveLength(1);
		expect(textos[0]).toContain('views.gallery.filterImages');
	});
});

describe('elegir una sugerencia', () => {
	test('una etiqueta pone su ruta como texto y busca con ella', async () => {
		wrapper = await mountView();
		await escribir(wrapper, 'tok');

		await opciones(wrapper)[0].trigger('click');
		await flushPromises();

		expect(campo(wrapper).props('modelValue')).toBe('viaje|japón|tokio');
		expect(ultimoFiltro().query).toBe('viaje|japón|tokio');
		expect(opciones(wrapper)).toHaveLength(0);
	});

	test('un tipo aplica el filtro de tipo y limpia el texto', async () => {
		wrapper = await mountView();
		await escribir(wrapper, 'views.gallery.filterVid');

		const tipo = opciones(wrapper).find((o) => o.text().includes('views.gallery.filterVideos'));
		await tipo?.trigger('click');
		await flushPromises();

		expect(campo(wrapper).props('modelValue')).toBe('');
		const filtro = ultimoFiltro();
		expect(filtro.mediaType).toBe('video');
		expect(filtro.query).toBeNull();
	});

	test('elegir cancela el rebote pendiente: lo escrito antes no pisa la elección', async () => {
		wrapper = await mountView();
		await escribir(wrapper, 'tok');
		// Se sigue escribiendo y, antes de que rebote, se elige la opción de la lista anterior.
		wrapper.findComponent(SearchField).vm.$emit('update:modelValue', 'toki');

		await opciones(wrapper)[0].trigger('click');
		jest.advanceTimersByTime(500);
		await flushPromises();

		expect(campo(wrapper).props('modelValue')).toBe('viaje|japón|tokio');
		expect(ultimoFiltro().query).toBe('viaje|japón|tokio');
	});
});

describe('el teclado', () => {
	const tecla = (view: VueWrapper, key: string) =>
		view.find('input').trigger('keydown', { key });

	test('las flechas recorren la lista y marcan la opción activa en el campo', async () => {
		wrapper = await mountView();
		await escribir(wrapper, 'tok');

		await tecla(wrapper, 'ArrowDown');
		expect(opciones(wrapper)[0].attributes('aria-selected')).toBe('true');
		expect(campo(wrapper).props('activeOptionId')).toBe(opciones(wrapper)[0].attributes('id'));

		await tecla(wrapper, 'ArrowDown');
		expect(opciones(wrapper)[1].attributes('aria-selected')).toBe('true');

		await tecla(wrapper, 'ArrowDown');
		expect(opciones(wrapper)[0].attributes('aria-selected')).toBe('true');

		await tecla(wrapper, 'ArrowUp');
		expect(opciones(wrapper)[1].attributes('aria-selected')).toBe('true');
	});

	test('Enter con una opción resaltada la elige y el campo no busca el texto crudo', async () => {
		wrapper = await mountView();
		await escribir(wrapper, 'tok');
		await tecla(wrapper, 'ArrowDown');
		const antes = filtros().length;

		await tecla(wrapper, 'Enter');
		await flushPromises();

		const nuevos = filtros().slice(antes);
		expect(nuevos.map((f) => f.query)).toEqual(['viaje|japón|tokio']);
		expect(campo(wrapper).props('modelValue')).toBe('viaje|japón|tokio');
	});

	test('Enter sin opción resaltada busca el texto tal cual', async () => {
		wrapper = await mountView();
		await escribir(wrapper, 'tok');
		const antes = filtros().length;

		await tecla(wrapper, 'Enter');
		await flushPromises();

		expect(filtros().slice(antes).map((f) => f.query)).toEqual(['tok']);
		expect(opciones(wrapper)).toHaveLength(0);
	});

	test('Escape cierra la lista sin buscar ni borrar lo escrito', async () => {
		wrapper = await mountView();
		await escribir(wrapper, 'tok');
		const antes = filtros().length;

		await tecla(wrapper, 'Escape');
		await flushPromises();

		expect(opciones(wrapper)).toHaveLength(0);
		expect(filtros().length).toBe(antes);
		expect(campo(wrapper).props('modelValue')).toBe('tok');
	});
});

describe('cerrar al tocar afuera', () => {
	test('un clic fuera del campo y su lista cierra las sugerencias', async () => {
		wrapper = await mountView();
		await escribir(wrapper, 'tok');
		expect(opciones(wrapper).length).toBeGreaterThan(0);

		document.body.dispatchEvent(new Event('pointerdown', { bubbles: true }));
		await flushPromises();

		expect(opciones(wrapper)).toHaveLength(0);
	});

	test('un toque dentro de la lista no la cierra antes de elegir', async () => {
		wrapper = await mountView();
		await escribir(wrapper, 'tok');

		opciones(wrapper)[0].element.dispatchEvent(new Event('pointerdown', { bubbles: true }));
		await flushPromises();

		expect(opciones(wrapper).length).toBeGreaterThan(0);
	});
});

describe('una carga de sugerencias tardía no reabre la lista cerrada', () => {
	/** Lista abierta con un primer prefijo y una segunda consulta todavía en vuelo. */
	async function conCargaEnVuelo() {
		const view = await mountView();
		const sugerencias = diferirInvoke('search_suggestions');
		await escribir(view, 'tok');
		sugerencias.resolver(0, ['viaje|japón|tokio']);
		await flushPromises();
		expect(opciones(view)).toHaveLength(1);

		await escribir(view, 'toki');
		expect(sugerencias.llamadas).toBe(2);
		return { view, sugerencias };
	}

	test('elegir una sugerencia mientras la consulta sigue en vuelo no la reabre al llegar', async () => {
		const { view, sugerencias } = await conCargaEnVuelo();

		await opciones(view)[0].trigger('click');
		sugerencias.resolver(1, ['tokio-2']);
		await flushPromises();

		expect(opciones(view)).toHaveLength(0);
		expect(view.find('[role="listbox"]').exists()).toBe(false);
	});

	test('Escape con la consulta en vuelo tampoco la reabre al llegar', async () => {
		const { view, sugerencias } = await conCargaEnVuelo();

		await view.find('input').trigger('keydown', { key: 'Escape' });
		sugerencias.resolver(1, ['tokio-2']);
		await flushPromises();

		expect(view.find('[role="listbox"]').exists()).toBe(false);
	});

	test('un clic afuera con la consulta en vuelo tampoco la reabre al llegar', async () => {
		const { view, sugerencias } = await conCargaEnVuelo();

		document.body.dispatchEvent(new Event('pointerdown', { bubbles: true }));
		await flushPromises();
		sugerencias.resolver(1, ['tokio-2']);
		await flushPromises();

		expect(view.find('[role="listbox"]').exists()).toBe(false);
	});
});
