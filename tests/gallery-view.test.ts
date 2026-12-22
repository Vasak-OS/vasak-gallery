/**
 * La vista de la galería: la cabecera y dónde va la línea de tiempo.
 *
 * La cabecera es el `PageHeader` de la librería con los filtros como
 * `ActionButton` (decisión 3 de vue-libvasak#74: siguen siendo acciones, no un
 * selector con uno elegido). Los emojis de cada botón pasaron a iconos del
 * tema.
 *
 * Y en una ventana angosta va una columna por vez: por debajo de 30 rem la
 * línea de tiempo no se queda al lado de la grilla, se abre encima con el botón
 * de la cabecera, como en una aplicación de teléfono. Lo decide una consulta de
 * contenedor sobre la ventana, no un punto de corte de la pantalla: en
 * WebKitGTK `matchMedia` no avisa, y la vista no sabe en qué ventana está. Lo
 * que estas pruebas pueden ver son las clases y el estado; que a 240 y 360 se
 * vea bien lo dicen las capturas del banco.
 */

import { afterEach, describe, expect, test } from 'bun:test';
import { ActionButton, Chip, PageHeader } from '@vasakgroup/vue-libvasak';
import { flushPromises, mount, type VueWrapper } from '@vue/test-utils';
import { createMemoryHistory, createRouter } from 'vue-router';
import Lightbox from '@/components/Lightbox.vue';
import TimelineSidebar from '@/components/TimelineSidebar.vue';
import type { MediaItem } from '@/types/gallery';
import GalleryView from '@/views/GalleryView.vue';
import { argumentosDe, olvidarTodo, responderInvoke } from './dobles';

let wrapper: VueWrapper | null = null;

afterEach(() => {
	wrapper?.unmount();
	wrapper = null;
	olvidarTodo();
});

const anItem: MediaItem = {
	id: 1,
	original_path: '/home/pato/Imágenes/a.jpg',
	thumbnail_path: '/home/pato/.cache/vasak-gallery/a.jpg',
	media_type: 'image',
	created_at: '2026-09-20T00:00:00Z',
	file_size: 1024,
};

/** El enrutador de la aplicación, con rutas vacías: alcanza para ver adónde va. */
function makeRouter() {
	const empty = { render: () => null };
	return createRouter({
		history: createMemoryHistory(),
		routes: [
			{ path: '/', name: 'gallery', component: empty },
			{ path: '/duplicates', name: 'duplicates', component: empty },
			{ path: '/tags', name: 'tags', component: empty },
		],
	});
}

let router = makeRouter();

async function mountView(query: Record<string, string> = {}) {
	router = makeRouter();
	await router.push({ name: 'gallery', query });
	await router.isReady();
	// El escaneo espera eventos del backend que acá no llegan: se lo deja
	// colgado y la grilla carga lo que hay.
	responderInvoke('scan_media', new Promise(() => {}));
	responderInvoke('search_media', [anItem]);
	const view = mount(GalleryView, { global: { plugins: [router] } });
	await flushPromises();
	return view;
}

const toggle = (view: VueWrapper) =>
	view.findAllComponents(ActionButton).find((b) => b.props('icon') === 'x-office-calendar');

describe('la cabecera', () => {
	test('es la de la librería, con la sección arriba y el título grande', async () => {
		wrapper = await mountView();

		const header = wrapper.findComponent(PageHeader);
		expect(header.props('eyebrow')).toBe('views.gallery.section');
		expect(header.props('title')).toBe('views.gallery.title');
		expect(header.props('size')).toBe('lg');
	});

	test('los filtros son botones de la librería con iconos del tema y sin emojis', async () => {
		wrapper = await mountView();

		const icons = wrapper
			.findComponent(PageHeader)
			.findAllComponents(ActionButton)
			.map((b) => b.props('icon'));
		expect(icons).toEqual([
			'view-refresh',
			'view-grid',
			'image-x-generic',
			'video-x-generic',
			'document-open-recent',
			'edit-copy',
			'mark-location',
			'tag',
			'x-office-calendar',
		]);
		expect(wrapper.findComponent(PageHeader).text()).not.toMatch(/[🔄📋🖼🎬]/u);
	});

	test('el botón de duplicados lleva a la vista de duplicados', async () => {
		wrapper = await mountView();

		const button = wrapper.findAllComponents(ActionButton).find((b) => b.props('icon') === 'edit-copy');
		expect(button?.props('label')).toBe('views.gallery.duplicates');
		expect(router.currentRoute.value.name).toBe('gallery');

		await button?.trigger('click');
		await flushPromises();

		expect(router.currentRoute.value.name).toBe('duplicates');
	});
});

describe('la línea de tiempo en una ventana angosta', () => {
	test('al lado de la grilla sólo desde 30 rem de ventana', async () => {
		wrapper = await mountView();

		const docked = wrapper.find('[data-timeline-docked]');
		expect(docked.classes()).toEqual(expect.arrayContaining(['hidden', '@min-[30rem]/window:flex']));
		expect(wrapper.classes()).toContain('@container/window');
	});

	test('el botón para abrirla sólo aparece por debajo de ese ancho', async () => {
		wrapper = await mountView();

		expect(toggle(wrapper)?.classes()).toContain('@min-[30rem]/window:hidden');
		expect(toggle(wrapper)?.props('pressed')).toBe(false);
	});

	test('el botón la abre encima de la grilla, desplegada', async () => {
		wrapper = await mountView();
		expect(wrapper.find('[data-timeline-overlay]').exists()).toBe(false);

		await toggle(wrapper)?.trigger('click');

		const overlay = wrapper.find('[data-timeline-overlay]');
		expect(overlay.exists()).toBe(true);
		expect(overlay.classes()).toContain('@min-[30rem]/window:hidden');
		expect(overlay.findComponent(TimelineSidebar).props('alwaysExpanded')).toBe(true);
		expect(toggle(wrapper)?.props('pressed')).toBe(true);
	});

	test('elegir un mes la cierra, y el botón también', async () => {
		wrapper = await mountView();

		await toggle(wrapper)?.trigger('click');
		wrapper.find('[data-timeline-overlay]').findComponent(TimelineSidebar).vm.$emit('jump', '2026-09');
		await flushPromises();

		expect(wrapper.find('[data-timeline-overlay]').exists()).toBe(false);

		await toggle(wrapper)?.trigger('click');
		await toggle(wrapper)?.trigger('click');

		expect(wrapper.find('[data-timeline-overlay]').exists()).toBe(false);
	});
});

describe('el filtro por etiqueta', () => {
	/** El filtro de la última consulta de la grilla. */
	const lastFilter = () => {
		const calls = argumentosDe('search_media') as { filter: Record<string, unknown> }[];
		return calls[calls.length - 1]?.filter;
	};

	test('el botón de etiquetas lleva al gestor', async () => {
		wrapper = await mountView();

		const button = wrapper.findAllComponents(ActionButton).find((b) => b.props('icon') === 'tag');
		expect(button?.props('label')).toBe('views.gallery.tags');

		await button?.trigger('click');
		await flushPromises();

		expect(router.currentRoute.value.name).toBe('tags');
	});

	test('sin ?tag= no hay pastilla y la grilla no filtra por etiqueta', async () => {
		wrapper = await mountView();

		expect(wrapper.findComponent(Chip).exists()).toBe(false);
		expect(lastFilter()?.tags).toBeNull();
	});

	test('con ?tag= la grilla manda la etiqueta en search_media y se ve la pastilla', async () => {
		wrapper = await mountView({ tag: 'viaje|japón' });

		expect(lastFilter()?.tags).toBe('viaje|japón');
		const chip = wrapper.findComponent(Chip);
		expect(chip.exists()).toBe(true);
		expect(chip.props('label')).toBe('viaje|japón');
	});

	test('cambiar ?tag= reconsulta la grilla con la etiqueta nueva', async () => {
		wrapper = await mountView({ tag: 'viaje' });

		await router.push({ name: 'gallery', query: { tag: 'playa' } });
		await flushPromises();

		expect(lastFilter()?.tags).toBe('playa');
		expect(wrapper.findComponent(Chip).props('label')).toBe('playa');
	});

	test('quitar la pastilla saca la etiqueta de la URL y de la consulta', async () => {
		wrapper = await mountView({ tag: 'viaje' });

		await wrapper.findComponent(Chip).trigger('click');
		await flushPromises();

		expect(router.currentRoute.value.query.tag).toBeUndefined();
		expect(wrapper.findComponent(Chip).exists()).toBe(false);
		expect(lastFilter()?.tags).toBeNull();
	});
});

describe('editar las etiquetas desde el visor', () => {
	const searches = () => argumentosDe('search_media').length;
	const edited: MediaItem = { ...anItem, tags: [] };

	test('con un filtro por etiqueta activo reconsulta la grilla: la foto puede salir del filtro', async () => {
		wrapper = await mountView({ tag: 'viaje' });
		const before = searches();

		wrapper.findComponent(Lightbox).vm.$emit('metadata-updated', edited);
		await flushPromises();

		expect(searches()).toBe(before + 1);
	});

	test('sin filtro por etiqueta cambia el ítem en su lugar y no reconsulta', async () => {
		wrapper = await mountView();
		const before = searches();

		wrapper.findComponent(Lightbox).vm.$emit('metadata-updated', edited);
		await flushPromises();

		expect(searches()).toBe(before);
	});
});
