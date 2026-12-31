/**
 * La vista de álbumes: la lista con su conteo, los ítems del álbum elegido y
 * crear, renombrar, borrar y quitar una foto.
 *
 * Los diálogos se teletransportan al `body`: se los busca ahí y se limpian a
 * mano pase lo que pase.
 */
import { afterEach, describe, expect, test } from 'bun:test';
import { ActionButton } from '@vasakgroup/vue-libvasak';
import { flushPromises, mount, type VueWrapper } from '@vue/test-utils';
import { createMemoryHistory, createRouter } from 'vue-router';
import type { Album, MediaItem } from '@/types/gallery';
import Lightbox from '@/components/Lightbox.vue';
import Slideshow from '@/components/Slideshow.vue';
import MediaCard from '@/components/ui/MediaCard.vue';
import AlbumsView from '@/views/AlbumsView.vue';
import {
	argumentosDe,
	diferirInvoke,
	elegirEnElMenu,
	invocaciones,
	menusMostrados,
	olvidarTodo,
	responderInvoke,
} from './dobles';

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

const album = (id: number, name: string, item_count: number): Album => ({ id, name, item_count });

const albums = [album(1, 'Playa', 2), album(2, 'Viaje', 0)];

function makeRouter() {
	const empty = { render: () => null };
	return createRouter({
		history: createMemoryHistory(),
		routes: [
			{ path: '/', name: 'gallery', component: empty },
			{ path: '/albums', name: 'albums', component: empty },
		],
	});
}

async function mountView(list: Album[] | Error = albums) {
	responderInvoke('list_albums', list);
	responderInvoke('album_items', [photo(10), photo(11)]);
	responderInvoke('create_album', album(3, 'Nuevo', 0));
	responderInvoke('rename_album', undefined);
	responderInvoke('delete_album', undefined);
	responderInvoke('remove_from_album', 1);
	const router = makeRouter();
	await router.push({ name: 'albums' });
	await router.isReady();
	const view = mount(AlbumsView, { global: { plugins: [router] }, attachTo: document.body });
	await flushPromises();
	return { view, router };
}

const sideButton = (view: VueWrapper, name: string) =>
	view.findAll('aside button').find((b) => b.text().includes(name));
const actionButton = (view: VueWrapper, label: string) =>
	view.findAllComponents(ActionButton).find((b) => b.props('label') === label);

const dialog = () => document.body.querySelector('[role="dialog"]');
const dialogText = () => dialog()?.textContent ?? '';
const dialogButton = (text: string) =>
	[...document.body.querySelectorAll('[role="dialog"] button')].find((b) => b.textContent?.includes(text)) as
		| HTMLButtonElement
		| undefined;

async function typeInDialog(value: string) {
	const input = document.body.querySelector('[role="dialog"] input') as HTMLInputElement;
	input.value = value;
	input.dispatchEvent(new Event('input', { bubbles: true }));
	await flushPromises();
}

/** Monta la vista y abre el álbum «Playa». */
async function withPlayaOpen() {
	const mounted = await mountView();
	await sideButton(mounted.view, 'Playa')?.trigger('click');
	await flushPromises();
	return mounted;
}

describe('la lista de álbumes', () => {
	test('pide list_albums y muestra cada álbum con su conteo', async () => {
		({ view: wrapper } = await mountView());

		expect(argumentosDe('list_albums')).toHaveLength(1);
		const playa = sideButton(wrapper, 'Playa');
		const viaje = sideButton(wrapper, 'Viaje');
		expect(playa?.text()).toContain('2');
		expect(viaje?.text()).toContain('0');
	});

	test('sin álbumes muestra el estado vacío', async () => {
		({ view: wrapper } = await mountView([]));

		expect(wrapper.text()).toContain('views.albums.empty');
	});

	test('si el backend falla muestra el error', async () => {
		({ view: wrapper } = await mountView(new Error('sin base')));

		expect(wrapper.text()).toContain('views.albums.loadError');
	});

	test('sin álbum elegido invita a elegir uno y no pide ítems', async () => {
		({ view: wrapper } = await mountView());

		expect(wrapper.text()).toContain('views.albums.pick');
		expect(argumentosDe('album_items')).toHaveLength(0);
	});

	test('el botón de volver lleva a la galería', async () => {
		let router: ReturnType<typeof makeRouter>;
		({ view: wrapper, router } = await mountView());

		await actionButton(wrapper, 'views.albums.back')?.trigger('click');
		await flushPromises();

		expect(router.currentRoute.value.name).toBe('gallery');
	});
});

describe('elegir un álbum', () => {
	test('pide sus ítems con el albumId y los dibuja', async () => {
		({ view: wrapper } = await withPlayaOpen());

		expect(argumentosDe('album_items')).toEqual([{ albumId: 1 }]);
		expect(wrapper.find('button[data-media-id="10"]').exists()).toBe(true);
		expect(wrapper.find('button[data-media-id="11"]').exists()).toBe(true);
		expect(sideButton(wrapper, 'Playa')?.attributes('aria-pressed')).toBe('true');
	});

	test('un álbum sin fotos dice que está vacío', async () => {
		({ view: wrapper } = await mountView());
		responderInvoke('album_items', []);

		await sideButton(wrapper, 'Viaje')?.trigger('click');
		await flushPromises();

		expect(wrapper.text()).toContain('views.albums.emptyAlbum');
	});

	test('si falla album_items muestra el error', async () => {
		({ view: wrapper } = await mountView());
		responderInvoke('album_items', new Error('sin base'));

		await sideButton(wrapper, 'Playa')?.trigger('click');
		await flushPromises();

		expect(wrapper.text()).toContain('views.albums.itemsError');
	});
});

describe('crear un álbum', () => {
	test('el diálogo no deja confirmar con el nombre en blanco', async () => {
		({ view: wrapper } = await mountView());

		await actionButton(wrapper, 'views.albums.new')?.trigger('click');
		await flushPromises();
		await typeInDialog('    ');

		expect(dialogText()).toContain('views.albums.newTitle');
		expect(dialogButton('views.albums.create')?.disabled).toBe(true);
		expect(argumentosDe('create_album')).toHaveLength(0);
	});

	test('confirmar manda create_album, recarga y abre el álbum nuevo', async () => {
		({ view: wrapper } = await mountView());
		await actionButton(wrapper, 'views.albums.new')?.trigger('click');
		await flushPromises();
		await typeInDialog('Nuevo');

		dialogButton('views.albums.create')?.click();
		await flushPromises();

		expect(argumentosDe('create_album')).toEqual([{ name: 'Nuevo' }]);
		expect(argumentosDe('list_albums')).toHaveLength(2);
		expect(argumentosDe('album_items')).toEqual([{ albumId: 3 }]);
		expect(dialog()).toBeNull();
	});
});

describe('renombrar un álbum', () => {
	test('el diálogo arranca con el nombre actual y confirmar manda {id, name}', async () => {
		({ view: wrapper } = await withPlayaOpen());

		await actionButton(wrapper, 'views.albums.rename')?.trigger('click');
		await flushPromises();
		expect((document.body.querySelector('[role="dialog"] input') as HTMLInputElement).value).toBe('Playa');
		await typeInDialog('Costa');
		dialogButton('views.albums.renameConfirm')?.click();
		await flushPromises();

		expect(argumentosDe('rename_album')).toEqual([{ id: 1, name: 'Costa' }]);
		expect(argumentosDe('list_albums')).toHaveLength(2);
		expect(dialog()).toBeNull();
	});

	test('con el nombre en blanco no se puede confirmar', async () => {
		({ view: wrapper } = await withPlayaOpen());
		await actionButton(wrapper, 'views.albums.rename')?.trigger('click');
		await flushPromises();

		await typeInDialog('   ');

		expect(dialogButton('views.albums.renameConfirm')?.disabled).toBe(true);
		expect(argumentosDe('rename_album')).toHaveLength(0);
	});
});

describe('borrar un álbum', () => {
	test('pide confirmación y todavía no borra', async () => {
		({ view: wrapper } = await withPlayaOpen());

		await actionButton(wrapper, 'views.albums.delete')?.trigger('click');
		await flushPromises();

		expect(dialogText()).toContain('views.albums.deleteTitle');
		expect(argumentosDe('delete_album')).toHaveLength(0);
	});

	test('confirmar manda delete_album, recarga y vuelve a «elegí un álbum»', async () => {
		({ view: wrapper } = await withPlayaOpen());
		await actionButton(wrapper, 'views.albums.delete')?.trigger('click');
		await flushPromises();
		responderInvoke('list_albums', [album(2, 'Viaje', 0)]);

		dialogButton('views.albums.deleteConfirm')?.click();
		await flushPromises();

		expect(argumentosDe('delete_album')).toEqual([{ id: 1 }]);
		expect(wrapper.text()).toContain('views.albums.pick');
		expect(sideButton(wrapper, 'Playa')).toBeUndefined();
		expect(dialog()).toBeNull();
	});

	test('cancelar no borra nada', async () => {
		({ view: wrapper } = await withPlayaOpen());
		await actionButton(wrapper, 'views.albums.delete')?.trigger('click');
		await flushPromises();

		dialogButton('views.albums.cancel')?.click();
		await flushPromises();

		expect(argumentosDe('delete_album')).toHaveLength(0);
		expect(dialog()).toBeNull();
	});
});

describe('quitar una foto del álbum', () => {
	test('el menú contextual de una foto ofrece «Quitar del álbum»', async () => {
		({ view: wrapper } = await withPlayaOpen());

		await wrapper.find('button[data-media-id="10"]').trigger('contextmenu');
		await flushPromises();

		expect(menusMostrados).toHaveLength(1);
		expect(menusMostrados[0]?.map((e) => e.id)).toContain('removeFromAlbum');
	});

	test('elegirla manda remove_from_album con ese ítem y recarga lista e ítems', async () => {
		({ view: wrapper } = await withPlayaOpen());
		elegirEnElMenu('removeFromAlbum');
		const itemsBefore = argumentosDe('album_items').length;
		const albumsBefore = argumentosDe('list_albums').length;

		await wrapper.find('button[data-media-id="11"]').trigger('contextmenu');
		await flushPromises();

		expect(argumentosDe('remove_from_album')).toEqual([{ albumId: 1, mediaIds: [11] }]);
		expect(argumentosDe('album_items')).toHaveLength(itemsBefore + 1);
		expect(argumentosDe('list_albums')).toHaveLength(albumsBefore + 1);
	});

	test('cerrar el menú sin elegir no quita nada', async () => {
		({ view: wrapper } = await withPlayaOpen());

		await wrapper.find('button[data-media-id="10"]').trigger('contextmenu');
		await flushPromises();

		expect(argumentosDe('remove_from_album')).toHaveLength(0);
		expect(invocaciones.some((i) => i.comando === 'remove_from_album')).toBe(false);
	});
});

describe('actualizar', () => {
	test('con un álbum elegido reconsulta la lista y también sus ítems', async () => {
		({ view: wrapper } = await withPlayaOpen());
		expect(argumentosDe('album_items')).toHaveLength(1);
		expect(argumentosDe('list_albums')).toHaveLength(1);

		await actionButton(wrapper, 'views.albums.reload')?.trigger('click');
		await flushPromises();

		expect(argumentosDe('list_albums')).toHaveLength(2);
		expect(argumentosDe('album_items')).toHaveLength(2);
		expect(argumentosDe('album_items')[1]).toEqual({ albumId: 1 });
	});

	test('sin álbum elegido sólo reconsulta la lista', async () => {
		({ view: wrapper } = await mountView());

		await actionButton(wrapper, 'views.albums.reload')?.trigger('click');
		await flushPromises();

		expect(argumentosDe('list_albums')).toHaveLength(2);
		expect(argumentosDe('album_items')).toHaveLength(0);
	});
});

describe('editar desde el visor de un álbum', () => {
	const updated: MediaItem = { ...photo(11), rating: 4, tags: ['viaje'] };

	async function withViewerOpen() {
		const mounted = await withPlayaOpen();
		await mounted.view.find('button[data-media-id="10"]').trigger('click');
		await flushPromises();
		return mounted.view;
	}

	const cardOf = (view: VueWrapper, id: number) =>
		view.findAllComponents(MediaCard).find((c) => c.props('item').id === id);

	for (const evento of ['metadata-updated', 'capture-date-updated']) {
		test(`${evento} se refleja en la grilla y en el visor`, async () => {
			wrapper = await withViewerOpen();
			const lightbox = wrapper.findComponent(Lightbox);
			expect(lightbox.props('isOpen')).toBe(true);

			lightbox.vm.$emit(evento, updated);
			await flushPromises();

			expect(cardOf(wrapper, 11)?.props('item').rating).toBe(4);
			expect(cardOf(wrapper, 11)?.props('item').tags).toEqual(['viaje']);
			expect(cardOf(wrapper, 10)?.props('item').rating).toBeUndefined();
			const inViewer = wrapper.findComponent(Lightbox).props('items').find((i: MediaItem) => i.id === 11);
			expect(inViewer?.rating).toBe(4);
		});
	}

	test('si el actualizado es el abierto, cambia también currentItem', async () => {
		wrapper = await withViewerOpen();

		wrapper.findComponent(Lightbox).vm.$emit('metadata-updated', { ...photo(10), rating: 5 });
		await flushPromises();

		expect(wrapper.findComponent(Lightbox).props('currentItem')?.rating).toBe(5);
	});
});

describe('la presentación con el álbum a medio cargar', () => {
	const slideshowButton = (view: VueWrapper) => actionButton(view, 'views.albums.slideshow.start');
	const isOpen = (view: VueWrapper) => view.findComponent(Slideshow).props('isOpen');

	/** «Playa» abierto y cargado; después se elige «Viaje» y su carga queda pendiente. */
	async function cargandoOtroAlbum() {
		const mounted = await withPlayaOpen();
		const carga = diferirInvoke('album_items');
		await sideButton(mounted.view, 'Viaje')?.trigger('click');
		await flushPromises();
		expect(carga.llamadas).toBe(1);
		return { view: mounted.view, carga };
	}

	test('con el álbum cargado el botón está habilitado y abre la presentación', async () => {
		({ view: wrapper } = await withPlayaOpen());

		expect(slideshowButton(wrapper)?.props('disabled')).toBe(false);
		slideshowButton(wrapper)?.vm.$emit('click');
		await flushPromises();

		expect(isOpen(wrapper)).toBe(true);
	});

	test('mientras el álbum carga, el botón queda deshabilitado', async () => {
		({ view: wrapper } = await cargandoOtroAlbum());

		expect(slideshowButton(wrapper)?.props('disabled')).toBe(true);
	});

	test('mientras el álbum carga, pedir la presentación no la abre con las fotos del álbum anterior', async () => {
		({ view: wrapper } = await cargandoOtroAlbum());

		slideshowButton(wrapper)?.vm.$emit('click');
		await flushPromises();

		expect(isOpen(wrapper)).toBe(false);
	});

	test('si el álbum falló al cargar, el botón queda deshabilitado y no abre', async () => {
		({ view: wrapper } = await withPlayaOpen());
		responderInvoke('album_items', new Error('sin base'));
		await sideButton(wrapper, 'Viaje')?.trigger('click');
		await flushPromises();

		expect(slideshowButton(wrapper)?.props('disabled')).toBe(true);
		slideshowButton(wrapper)?.vm.$emit('click');
		await flushPromises();
		expect(isOpen(wrapper)).toBe(false);
	});
});
