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
import { ActionButton, Chip, PageHeader, SearchField } from '@vasakgroup/vue-libvasak';
import { flushPromises, mount, type VueWrapper } from '@vue/test-utils';
import { createMemoryHistory, createRouter } from 'vue-router';
import Lightbox from '@/components/Lightbox.vue';
import Slideshow from '@/components/Slideshow.vue';
import ImageGrid from '@/components/ImageGrid.vue';
import TimelineSidebar from '@/components/TimelineSidebar.vue';
import type { MediaItem } from '@/types/gallery';
import GalleryView from '@/views/GalleryView.vue';
import { argumentosDe, diferirInvoke, invocaciones, olvidarTodo, ponerTraduccion, responderInvoke } from './dobles';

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
			{ path: '/albums', name: 'albums', component: empty },
		],
	});
}

let router = makeRouter();

async function mountView(query: Record<string, string> = {}, items: MediaItem[] = [anItem]) {
	router = makeRouter();
	await router.push({ name: 'gallery', query });
	await router.isReady();
	// El escaneo espera eventos del backend que acá no llegan: se lo deja
	// colgado y la grilla carga lo que hay.
	responderInvoke('scan_media', new Promise(() => {}));
	responderInvoke('search_media', items);
	const view = mount(GalleryView, { global: { plugins: [router] }, attachTo: document.body });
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
			'document-save',
			'view-grid',
			'image-x-generic',
			'video-x-generic',
			'document-open-recent',
			'edit-copy',
			'mark-location',
			'tag',
			'folder',
			'object-select',
			'media-playback-start',
			'x-office-calendar',
		]);
		expect(wrapper.findComponent(PageHeader).text()).not.toMatch(/[🔄📋🖼🎬]/u);
	});

	test('la cabecera tiene el botón de importar, con su texto', async () => {
		wrapper = await mountView();

		const button = wrapper.findAllComponents(ActionButton).find((b) => b.props('icon') === 'document-save');

		expect(button?.props('label')).toBe('views.gallery.import');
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

describe('editar la descripción desde el visor con una búsqueda de texto', () => {
	const searches = () => argumentosDe('search_media').length;
	const conNota: MediaItem = { ...anItem, description: 'mar azul', rating: 2 };

	/** Vista con la foto abierta en el visor, y la búsqueda de texto dada. */
	async function conVisorAbierto(texto: string) {
		wrapper = await mountView({}, [conNota]);
		wrapper.findComponent(ImageGrid).vm.$emit('image-clicked', { item: conNota, items: [conNota] });
		await flushPromises();
		if (texto) {
			wrapper.findComponent(SearchField).vm.$emit('update:modelValue', texto);
			await flushPromises();
		}
		return wrapper;
	}

	test('con texto en la búsqueda, cambiar la nota reconsulta: la foto puede salir de los resultados', async () => {
		const view = await conVisorAbierto('azul');
		const before = searches();

		view.findComponent(Lightbox).vm.$emit('metadata-updated', { ...conNota, description: 'mar' });
		await flushPromises();

		expect(searches()).toBe(before + 1);
	});

	test('con texto en la búsqueda, limpiar la nota también reconsulta', async () => {
		const view = await conVisorAbierto('azul');
		const before = searches();

		view.findComponent(Lightbox).vm.$emit('metadata-updated', { ...conNota, description: null });
		await flushPromises();

		expect(searches()).toBe(before + 1);
	});

	test('sin texto en la búsqueda, cambiar la nota cambia el ítem en su lugar y no reconsulta', async () => {
		const view = await conVisorAbierto('');
		const before = searches();

		view.findComponent(Lightbox).vm.$emit('metadata-updated', { ...conNota, description: 'otra' });
		await flushPromises();

		expect(searches()).toBe(before);
	});

	test('con un texto en blanco tampoco reconsulta', async () => {
		const view = await conVisorAbierto('   ');
		const before = searches();

		view.findComponent(Lightbox).vm.$emit('metadata-updated', { ...conNota, description: 'otra' });
		await flushPromises();

		expect(searches()).toBe(before);
	});

	test('con texto en la búsqueda, cambiar sólo el puntaje (misma nota) no reconsulta', async () => {
		const view = await conVisorAbierto('azul');
		const before = searches();

		view.findComponent(Lightbox).vm.$emit('metadata-updated', { ...conNota, rating: 5 });
		await flushPromises();

		expect(searches()).toBe(before);
	});
});

describe('álbumes: selección y agregar al álbum', () => {
	const album = (id: number, name: string, item_count = 0) => ({ id, name, item_count });
	const other: MediaItem = { ...anItem, id: 2, original_path: '/home/pato/Imágenes/b.jpg' };

	const headerButton = (view: VueWrapper, icon: string) =>
		view.findComponent(PageHeader).findAllComponents(ActionButton).find((b) => b.props('icon') === icon);
	const dialog = () => document.body.querySelector('[role="dialog"]');
	const dialogButtons = () => [...document.body.querySelectorAll('[role="dialog"] button')] as HTMLButtonElement[];
	const dialogButton = (text: string) => dialogButtons().find((b) => b.textContent?.includes(text));

	afterEach(() => {
		for (const leftover of document.body.querySelectorAll('[role="dialog"]')) {
			leftover.parentElement?.remove();
		}
	});

	/** Monta con dos fotos, entra en modo selección y marca las pedidas. */
	async function selecting(marked: number[] = []) {
		const view = await mountView({}, [anItem, other]);
		await headerButton(view, 'object-select')?.trigger('click');
		await flushPromises();
		for (const id of marked) await view.find(`button[data-media-id="${id}"]`).trigger('click');
		return view;
	}

	const addButton = (view: VueWrapper) => view.findAllComponents(ActionButton).find((b) => b.props('icon') === 'list-add');

	test('el botón de álbumes lleva a la vista de álbumes', async () => {
		wrapper = await mountView();

		const button = headerButton(wrapper, 'folder');
		expect(button?.props('label')).toBe('views.gallery.albums');
		await button?.trigger('click');
		await flushPromises();

		expect(router.currentRoute.value.name).toBe('albums');
	});

	test('sin «Seleccionar» no hay barra de selección', async () => {
		wrapper = await mountView();

		expect(wrapper.text()).not.toContain('views.gallery.selection.addToAlbum');
		expect(headerButton(wrapper, 'object-select')?.props('pressed')).toBe(false);
	});

	test('«Seleccionar» muestra la barra con el conteo y deshabilita agregar sin marcas', async () => {
		wrapper = await selecting();

		expect(headerButton(wrapper, 'object-select')?.props('pressed')).toBe(true);
		expect(wrapper.text()).toContain('views.gallery.selection.addToAlbum');
		expect(addButton(wrapper)?.props('disabled')).toBe(true);
	});

	test('marcar fotos habilita agregar y las cuenta', async () => {
		ponerTraduccion('views.gallery.selection.count', '{0} elegidas');
		wrapper = await selecting([1, 2]);

		expect(wrapper.text()).toContain('2 elegidas');
		expect(addButton(wrapper)?.props('disabled')).toBe(false);
	});

	test('«Cancelar» sale del modo selección y esconde la barra', async () => {
		wrapper = await selecting([1]);

		const cancel = wrapper
			.findAllComponents(ActionButton)
			.find((b) => b.props('label') === 'views.gallery.selection.cancel');
		await cancel?.trigger('click');
		await flushPromises();

		expect(wrapper.text()).not.toContain('views.gallery.selection.addToAlbum');
		expect(headerButton(wrapper, 'object-select')?.props('pressed')).toBe(false);
	});

	test('«Agregar al álbum» abre el diálogo y pide la lista de álbumes', async () => {
		responderInvoke('list_albums', [album(1, 'Viaje', 3), album(2, 'Playa')]);
		wrapper = await selecting([1]);
		expect(dialog()).toBeNull();

		await addButton(wrapper)?.trigger('click');
		await flushPromises();

		expect(argumentosDe('list_albums')).toHaveLength(1);
		expect(dialog()?.textContent).toContain('Viaje');
		expect(dialog()?.textContent).toContain('Playa');
	});

	test('elegir un álbum manda add_to_album con los ids marcados y sale de la selección', async () => {
		responderInvoke('list_albums', [album(1, 'Viaje'), album(2, 'Playa')]);
		responderInvoke('add_to_album', 2);
		wrapper = await selecting([1, 2]);
		await addButton(wrapper)?.trigger('click');
		await flushPromises();

		dialogButton('Playa')?.click();
		await flushPromises();

		const calls = argumentosDe('add_to_album') as { albumId: number; mediaIds: number[] }[];
		expect(calls).toHaveLength(1);
		expect(calls[0]?.albumId).toBe(2);
		expect([...(calls[0]?.mediaIds ?? [])].sort()).toEqual([1, 2]);
		expect(dialog()).toBeNull();
		expect(wrapper.text()).not.toContain('views.gallery.selection.addToAlbum');
	});

	test('crear y agregar manda create_album y después add_to_album al álbum nuevo', async () => {
		responderInvoke('list_albums', []);
		responderInvoke('create_album', album(9, 'Cumple'));
		responderInvoke('add_to_album', 1);
		wrapper = await selecting([1]);
		await addButton(wrapper)?.trigger('click');
		await flushPromises();
		const input = document.body.querySelector('[role="dialog"] input') as HTMLInputElement;
		input.value = '  Cumple  ';
		input.dispatchEvent(new Event('input', { bubbles: true }));
		await flushPromises();

		dialogButton('views.gallery.addToAlbum.create')?.click();
		await flushPromises();

		expect(argumentosDe('create_album')).toEqual([{ name: '  Cumple  ' }]);
		expect(argumentosDe('add_to_album')).toEqual([{ albumId: 9, mediaIds: [1] }]);
		const order = invocaciones.map((i) => i.comando).filter((c) => c === 'create_album' || c === 'add_to_album');
		expect(order).toEqual(['create_album', 'add_to_album']);
	});

	test('con el nombre en blanco no se puede crear', async () => {
		responderInvoke('list_albums', []);
		wrapper = await selecting([1]);
		await addButton(wrapper)?.trigger('click');
		await flushPromises();
		const input = document.body.querySelector('[role="dialog"] input') as HTMLInputElement;
		input.value = '   ';
		input.dispatchEvent(new Event('input', { bubbles: true }));
		await flushPromises();

		dialogButton('views.gallery.addToAlbum.create')?.click();
		await flushPromises();

		expect(argumentosDe('create_album')).toHaveLength(0);
	});

	test('si add_to_album falla, no se pierde la selección', async () => {
		responderInvoke('list_albums', [album(1, 'Viaje')]);
		responderInvoke('add_to_album', new Error('sin base'));
		wrapper = await selecting([1]);
		await addButton(wrapper)?.trigger('click');
		await flushPromises();

		dialogButton('Viaje')?.click();
		await flushPromises();

		expect(argumentosDe('add_to_album')).toHaveLength(1);
		expect(wrapper.text()).toContain('views.gallery.selection.addToAlbum');
		expect(addButton(wrapper)?.props('disabled')).toBe(false);
	});

	test('si list_albums falla, el diálogo lo dice', async () => {
		responderInvoke('list_albums', new Error('sin base'));
		wrapper = await selecting([1]);

		await addButton(wrapper)?.trigger('click');
		await flushPromises();

		expect(dialog()?.textContent).toContain('views.gallery.addToAlbum.loadError');
	});

	test('el álbum recién creado queda en la lista y el nombre escrito se limpia', async () => {
		responderInvoke('list_albums', []);
		responderInvoke('create_album', album(9, 'Cumple'));
		responderInvoke('add_to_album', new Error('sin base'));
		wrapper = await selecting([1]);
		await addButton(wrapper)?.trigger('click');
		await flushPromises();
		const input = document.body.querySelector('[role="dialog"] input') as HTMLInputElement;
		input.value = 'Cumple';
		input.dispatchEvent(new Event('input', { bubbles: true }));
		await flushPromises();

		dialogButton('views.gallery.addToAlbum.create')?.click();
		await flushPromises();

		// El agregado falló: el diálogo sigue abierto y el álbum nuevo es el destino del reintento.
		expect(dialogButton('Cumple')).toBeDefined();
		expect(input.value).toBe('');
		responderInvoke('add_to_album', 1);
		dialogButton('Cumple')?.click();
		await flushPromises();
		expect(argumentosDe('add_to_album')).toEqual([
			{ albumId: 9, mediaIds: [1] },
			{ albumId: 9, mediaIds: [1] },
		]);
	});

	test('si se cierra el diálogo mientras se crea el álbum, no se agrega nada', async () => {
		responderInvoke('list_albums', []);
		responderInvoke('add_to_album', 1);
		const creacion = diferirInvoke('create_album');
		wrapper = await selecting([1]);
		await addButton(wrapper)?.trigger('click');
		await flushPromises();
		const input = document.body.querySelector('[role="dialog"] input') as HTMLInputElement;
		input.value = 'Cumple';
		input.dispatchEvent(new Event('input', { bubbles: true }));
		await flushPromises();
		dialogButton('views.gallery.addToAlbum.create')?.click();
		await flushPromises();
		expect(creacion.llamadas).toBe(1);

		dialogButton('views.gallery.addToAlbum.cancel')?.click();
		await flushPromises();
		creacion.resolver(0, album(9, 'Cumple'));
		await flushPromises();

		expect(argumentosDe('add_to_album')).toHaveLength(0);
		// La selección sigue: no se perdió nada.
		expect(addButton(wrapper)?.props('disabled')).toBe(false);
	});

	test('elegir un álbum manda sólo lo que estaba marcado al hacer clic', async () => {
		responderInvoke('list_albums', [album(1, 'Viaje')]);
		responderInvoke('add_to_album', 1);
		wrapper = await selecting([2]);
		await addButton(wrapper)?.trigger('click');
		await flushPromises();

		dialogButton('Viaje')?.click();
		await flushPromises();

		expect(argumentosDe('add_to_album')).toEqual([{ albumId: 1, mediaIds: [2] }]);
	});

	/** Escribe el nombre en el diálogo y aprieta «crear». */
	async function createNamed(name: string) {
		const input = document.body.querySelector('[role="dialog"] input') as HTMLInputElement;
		input.value = name;
		input.dispatchEvent(new Event('input', { bubbles: true }));
		await flushPromises();
		dialogButton('views.gallery.addToAlbum.create')?.click();
		await flushPromises();
	}

	test('si la lista falló al abrir, el álbum que se crea después se ve y el error se va', async () => {
		responderInvoke('list_albums', new Error('sin base'));
		responderInvoke('create_album', album(9, 'Cumple'));
		// El agregado falla para que el diálogo siga abierto.
		responderInvoke('add_to_album', new Error('sin base'));
		wrapper = await selecting([1]);
		await addButton(wrapper)?.trigger('click');
		await flushPromises();
		expect(dialog()?.textContent).toContain('views.gallery.addToAlbum.loadError');

		await createNamed('Cumple');

		expect(dialog()?.textContent).not.toContain('views.gallery.addToAlbum.loadError');
		expect(dialogButton('Cumple')).toBeDefined();
	});

	test('si la lista de apertura resuelve tarde, no borra el álbum creado mientras tanto', async () => {
		const apertura = diferirInvoke('list_albums');
		responderInvoke('create_album', album(9, 'Cumple'));
		responderInvoke('add_to_album', new Error('sin base'));
		wrapper = await selecting([1]);
		await addButton(wrapper)?.trigger('click');
		await flushPromises();
		expect(apertura.llamadas).toBe(1);

		await createNamed('Cumple');
		expect(dialogButton('Cumple')).toBeDefined();
		apertura.resolver(0, [album(1, 'Viaje')]);
		await flushPromises();

		expect(dialogButton('Cumple')).toBeDefined();
		// La respuesta vieja quedó descartada entera, no se mezcla.
		expect(dialogButton('Viaje')).toBeUndefined();
	});
});


describe('la presentación con la grilla a medio cargar', () => {
	const slideshowButton = (view: VueWrapper) =>
		view.findAllComponents(ActionButton).find((b) => b.props('icon') === 'media-playback-start');
	const isOpen = (view: VueWrapper) => view.findComponent(Slideshow).props('isOpen');

	/** Monta la vista con la grilla ya cargada y después deja la siguiente carga colgada o fallida. */
	async function conLaSiguienteCarga(respuesta: unknown) {
		const view = await mountView();
		responderInvoke('search_media', respuesta);
		view.findComponent(ImageGrid).vm.setSearch('otra cosa');
		await flushPromises();
		return view;
	}

	test('con la grilla cargada el botón está habilitado y abre la presentación', async () => {
		wrapper = await mountView();

		expect(slideshowButton(wrapper)?.props('disabled')).toBeFalsy();
		slideshowButton(wrapper)?.vm.$emit('click');
		await flushPromises();

		expect(isOpen(wrapper)).toBe(true);
	});

	test('mientras la grilla carga, el botón de presentación queda deshabilitado', async () => {
		wrapper = await conLaSiguienteCarga(new Promise(() => {}));

		expect(wrapper.findComponent(ImageGrid).vm.isLoading).toBe(true);
		expect(slideshowButton(wrapper)?.props('disabled')).toBe(true);
	});

	test('mientras la grilla carga, pedir la presentación no la abre con la secuencia vieja', async () => {
		wrapper = await conLaSiguienteCarga(new Promise(() => {}));

		slideshowButton(wrapper)?.vm.$emit('click');
		await flushPromises();

		expect(isOpen(wrapper)).toBe(false);
	});

	test('si la carga de la grilla falló, el botón queda deshabilitado', async () => {
		wrapper = await conLaSiguienteCarga(new Error('sin base'));

		expect(wrapper.findComponent(ImageGrid).vm.error).toBe('sin base');
		expect(slideshowButton(wrapper)?.props('disabled')).toBe(true);
	});

	test('si la carga de la grilla falló, pedir la presentación no la abre', async () => {
		wrapper = await conLaSiguienteCarga(new Error('sin base'));

		slideshowButton(wrapper)?.vm.$emit('click');
		await flushPromises();

		expect(isOpen(wrapper)).toBe(false);
	});
});
