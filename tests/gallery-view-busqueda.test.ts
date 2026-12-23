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
import ImageGrid from '@/components/ImageGrid.vue';
import Lightbox from '@/components/Lightbox.vue';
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
	// Escribir esconde la lista vieja, así que lo que se puede cerrar con una
	// consulta en vuelo es la búsqueda inmediata: Enter sin opción resaltada (o la
	// cruz del campo), que cierra la lista y busca ya.

	test('Enter con la consulta en vuelo busca y la respuesta tardía no abre la lista', async () => {
		wrapper = await mountView();
		const sugerencias = diferirInvoke('search_suggestions');
		await escribir(wrapper, 'tok');
		expect(sugerencias.llamadas).toBe(1);

		await wrapper.find('input').trigger('keydown', { key: 'Enter' });
		await flushPromises();
		sugerencias.resolver(0, ['viaje|japón|tokio']);
		await flushPromises();

		expect(ultimoFiltro().query).toBe('tok');
		expect(wrapper.find('[role="listbox"]').exists()).toBe(false);
		expect(campo(wrapper).props('expanded')).toBe(false);
	});

	test('una respuesta vieja no pisa a la de un texto más nuevo', async () => {
		wrapper = await mountView();
		const sugerencias = diferirInvoke('search_suggestions');
		await escribir(wrapper, 'tok');
		await escribir(wrapper, 'toki');
		expect(sugerencias.llamadas).toBe(2);

		sugerencias.resolver(1, ['nueva']);
		await flushPromises();
		sugerencias.resolver(0, ['vieja']);
		await flushPromises();

		const textos = opciones(wrapper).map((o) => o.text());
		expect(textos).toHaveLength(1);
		expect(textos[0]).toContain('nueva');
	});
});

describe('un clic afuera durante la primera consulta', () => {
	test('descarta la carga en vuelo: la respuesta tardía no abre la lista', async () => {
		wrapper = await mountView();
		const sugerencias = diferirInvoke('search_suggestions');
		await escribir(wrapper, 'tok');
		expect(sugerencias.llamadas).toBe(1);
		expect(opciones(wrapper)).toHaveLength(0);

		document.body.dispatchEvent(new Event('pointerdown', { bubbles: true }));
		await flushPromises();
		sugerencias.resolver(0, ['viaje|japón|tokio']);
		await flushPromises();

		expect(wrapper.find('[role="listbox"]').exists()).toBe(false);
		expect(opciones(wrapper)).toHaveLength(0);
		expect(campo(wrapper).props('expanded')).toBe(false);
	});

	test('un toque dentro del campo durante la carga no la descarta', async () => {
		wrapper = await mountView();
		const sugerencias = diferirInvoke('search_suggestions');
		await escribir(wrapper, 'tok');

		wrapper.find('input').element.dispatchEvent(new Event('pointerdown', { bubbles: true }));
		await flushPromises();
		sugerencias.resolver(0, ['viaje|japón|tokio']);
		await flushPromises();

		expect(opciones(wrapper).length).toBeGreaterThan(0);
	});
});

describe('la lista cerrada a propósito y el rebote', () => {
	const tecla = (view: VueWrapper, key: string) => view.find('input').trigger('keydown', { key });

	test('tras Escape, volver a escribir reabre la lista y la grilla busca el texto nuevo', async () => {
		wrapper = await mountView();
		await escribir(wrapper, 'tok');
		await tecla(wrapper, 'Escape');
		expect(opciones(wrapper)).toHaveLength(0);

		await escribir(wrapper, 'toki');

		expect(ultimoFiltro().query).toBe('toki');
		expect(opciones(wrapper).length).toBeGreaterThan(0);
	});

	test('tras elegir una sugerencia, escribir de nuevo vuelve a sugerir', async () => {
		wrapper = await mountView();
		await escribir(wrapper, 'tok');
		await opciones(wrapper)[0].trigger('click');
		await flushPromises();
		expect(opciones(wrapper)).toHaveLength(0);

		await escribir(wrapper, 'viaj');

		expect(argumentosDe('search_suggestions').at(-1)).toEqual({ prefix: 'viaj', limit: 8 });
		expect(opciones(wrapper).length).toBeGreaterThan(0);
	});

	test('escribir esconde la lista vieja y Enter antes del rebote busca el texto nuevo, no la sugerencia vieja', async () => {
		wrapper = await mountView();
		await escribir(wrapper, 'tok');
		await tecla(wrapper, 'ArrowDown');
		expect(opciones(wrapper)[0].attributes('aria-selected')).toBe('true');
		const antes = filtros().length;

		await wrapper.find('input').setValue('toki');
		expect(opciones(wrapper)).toHaveLength(0);
		await tecla(wrapper, 'Enter');
		await flushPromises();

		expect(filtros().slice(antes).map((f) => f.query)).toEqual(['toki']);
		expect(campo(wrapper).props('modelValue')).toBe('toki');
	});

	test('al escribir, la lista de la consulta anterior desaparece hasta que llega la fresca', async () => {
		wrapper = await mountView();
		await escribir(wrapper, 'tok');
		expect(opciones(wrapper).length).toBeGreaterThan(0);

		wrapper.findComponent(SearchField).vm.$emit('update:modelValue', 'toki');
		await flushPromises();
		expect(opciones(wrapper)).toHaveLength(0);
		expect(campo(wrapper).props('expanded')).toBe(false);

		jest.advanceTimersByTime(200);
		await flushPromises();
		expect(opciones(wrapper).length).toBeGreaterThan(0);
	});
});

describe('la lista delega el clic y el movimiento en el panel', () => {
	test('el movimiento del ratón sobre una opción la resalta', async () => {
		wrapper = await mountView();
		await escribir(wrapper, 'views.gallery.filterVid');

		await opciones(wrapper)[0].trigger('mousemove');

		expect(opciones(wrapper)[0].attributes('aria-selected')).toBe('true');
	});

	test('un clic sobre el texto interior de una opción elige esa opción', async () => {
		wrapper = await mountView();
		await escribir(wrapper, 'tok');

		await opciones(wrapper)[1].find('span').trigger('click');
		await flushPromises();

		expect(campo(wrapper).props('modelValue')).toBe('tokio-2');
	});
});

describe('editar las etiquetas desde el visor con una búsqueda de texto', () => {
	const searches = () => argumentosDe('search_media').length;
	const conEtiqueta: MediaItem = { ...anItem, tags: ['tokio'], rating: 2 };

	/** Vista con la foto abierta en el visor y, si se da, ese texto ya buscado. */
	async function conVisorAbierto(texto: string) {
		const view = await mountView();
		view.findComponent(ImageGrid).vm.$emit('image-clicked', { item: conEtiqueta, items: [conEtiqueta] });
		await flushPromises();
		if (texto) await escribir(view, texto);
		return view;
	}

	test('con texto en la búsqueda, quitar la etiqueta reconsulta: la foto puede salir de los resultados', async () => {
		wrapper = await conVisorAbierto('tokio');
		const before = searches();

		wrapper.findComponent(Lightbox).vm.$emit('metadata-updated', { ...conEtiqueta, tags: [] });
		await flushPromises();

		expect(searches()).toBe(before + 1);
	});

	test('sin texto ni filtro por etiqueta, cambiar sólo las etiquetas no reconsulta', async () => {
		wrapper = await conVisorAbierto('');
		const before = searches();

		wrapper.findComponent(Lightbox).vm.$emit('metadata-updated', { ...conEtiqueta, tags: [] });
		await flushPromises();

		expect(searches()).toBe(before);
	});

	test('con texto en la búsqueda, cambiar sólo el puntaje (mismas etiquetas) no reconsulta', async () => {
		wrapper = await conVisorAbierto('tokio');
		const before = searches();

		wrapper.findComponent(Lightbox).vm.$emit('metadata-updated', { ...conEtiqueta, rating: 5 });
		await flushPromises();

		expect(searches()).toBe(before);
	});
});
