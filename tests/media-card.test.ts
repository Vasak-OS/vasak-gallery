/**
 * La tarjeta de cada foto en la grilla.
 *
 * Desde vue-libvasak 2.2 sus piezas son de la librería: las insignias de tipo
 * (`Badge variant="overlay"`), el lugar mientras carga (`Skeleton`) y el icono
 * del vídeo, que era un 🎬 escrito y ahora sale del tema. Lo propio es la
 * tarjeta: la miniatura, el nombre y la fecha.
 */

import { afterEach, describe, expect, test } from 'bun:test';
import { mount, type VueWrapper } from '@vue/test-utils';
import { Badge, Skeleton, ThemeIcon } from '@vasakgroup/vue-libvasak';
import MediaCard from '@/components/ui/MediaCard.vue';
import type { MediaItem } from '@/types/gallery';

let wrapper: VueWrapper | null = null;

afterEach(() => {
	wrapper?.unmount();
	wrapper = null;
});

/** Lo mínimo que la tarjeta necesita para dibujarse. */
const anItem: MediaItem = {
	id: 7,
	original_path: '/home/pato/Imágenes/a.jpg',
	thumbnail_path: '/home/pato/.cache/vasak-gallery/a.jpg',
	media_type: 'image',
	created_at: '2026-09-20T00:00:00Z',
	file_size: 1024,
};

function mountCard(item: Partial<MediaItem> = {}) {
	return mount(MediaCard, { props: { item: { ...anItem, ...item } } });
}

describe('MediaCard', () => {
	test('se marca sola con el id, que es lo que busca la rejilla', () => {
		// La rejilla hace `closest('[data-media-id]')` para saber sobre cuál se
		// hizo clic derecho. Antes se lo pasaba desde afuera y llegaba acá por
		// caída de atributos; ahora la tarjeta lo pone en su propia raíz.
		wrapper = mountCard();

		expect(wrapper.find('button').attributes('data-media-id')).toBe('7');
	});

	test('sin la prop focused conserva el anillo de foco nativo del teclado', () => {
		// La tarjeta es un <button>: al llegar con Tab debe verse el foco aunque la
		// grilla no le haya pasado `focused`.
		wrapper = mountCard();

		const classes = wrapper.find('button').classes();
		expect(classes).toContain('focus-visible:ring-2');
		expect(classes).toContain('focus-visible:ring-ui-focus');
		expect(classes).not.toContain('ring-ui-focus');
	});

	test('y el clic llega con el elemento', async () => {
		wrapper = mountCard();

		await wrapper.find('button').trigger('click');

		expect(wrapper.emitted('click')?.[0]).toEqual([anItem]);
	});

	test('ya no sube al pasar el ratón', () => {
		// Once UI no mueve nada al pasar por encima: reacciona el velo.
		wrapper = mountCard();

		expect(wrapper.find('button').classes().some((c) => c.includes('translate'))).toBe(false);
	});

	test('mientras carga muestra el esqueleto de la librería', async () => {
		wrapper = mountCard();

		expect(wrapper.findComponent(Skeleton).exists()).toBe(true);

		await wrapper.find('img').trigger('load');

		expect(wrapper.findComponent(Skeleton).exists()).toBe(false);
	});

	test('una imagen común no lleva insignia', () => {
		wrapper = mountCard();

		expect(wrapper.findAllComponents(Badge)).toHaveLength(0);
	});

	test('el vídeo se marca con el icono del tema y no con un emoji', () => {
		wrapper = mountCard({ media_type: 'video', original_path: '/home/pato/Videos/a.webm' });

		const badge = wrapper.findComponent(Badge);
		expect(badge.props('variant')).toBe('overlay');
		expect(badge.findComponent(ThemeIcon).props('name')).toBe('video-x-generic');
		// Lleva nombre: es lo único que dice que es un vídeo.
		expect(badge.findComponent(ThemeIcon).props('alt')).toBe('components.mediaCard.video');
		expect(wrapper.text()).not.toContain('🎬');
	});

	test('un GIF lleva su insignia fija y la de tipo, las dos sobre la imagen', () => {
		wrapper = mountCard({ original_path: '/home/pato/Imágenes/a.gif' });

		const badges = wrapper.findAllComponents(Badge);
		expect(badges.map((b) => b.props('variant'))).toEqual(['overlay', 'overlay']);
		expect(badges.map((b) => b.text())).toEqual(['GIF', 'gif']);
	});

	test('si la miniatura no carga lo dice en una insignia', async () => {
		wrapper = mountCard();

		await wrapper.find('img').trigger('error');

		expect(wrapper.findComponent(Badge).text()).toBe('components.mediaCard.loadError');
		expect(wrapper.findComponent(Skeleton).exists()).toBe(false);
	});
});

describe('MediaCard en modo selección', () => {
	const circle = (w: VueWrapper) => w.find('div.rounded-corner-full');
	const thumb = (w: VueWrapper) => w.find('div.aspect-square');

	test('sin selectable no muestra indicador ni aria-pressed', () => {
		wrapper = mountCard();

		expect(circle(wrapper).exists()).toBe(false);
		expect(wrapper.find('button').attributes('aria-pressed')).toBeUndefined();
	});

	test('con selectable muestra el indicador vacío y aria-pressed en falso', () => {
		wrapper = mount(MediaCard, { props: { item: anItem, selectable: true } });

		expect(circle(wrapper).exists()).toBe(true);
		expect(wrapper.find('button').attributes('aria-pressed')).toBe('false');
		expect(circle(wrapper).findComponent(ThemeIcon).exists()).toBe(false);
	});

	test('marcada, el borde pasa al acento y el indicador lleva el tilde', () => {
		wrapper = mount(MediaCard, { props: { item: anItem, selectable: true, selected: true } });

		expect(wrapper.find('button').attributes('aria-pressed')).toBe('true');
		expect(thumb(wrapper).classes()).toContain('border-primary');
		expect(thumb(wrapper).classes()).not.toContain('border-ui-line');
		expect(circle(wrapper).findComponent(ThemeIcon).props('name')).toBe('object-select');
	});

	test('sin marcar, el borde sigue siendo el fino de siempre', () => {
		wrapper = mount(MediaCard, { props: { item: anItem, selectable: true, selected: false } });

		expect(thumb(wrapper).classes()).toContain('border-ui-line');
		expect(thumb(wrapper).classes()).not.toContain('border-primary');
	});

	test('selected sin selectable no pinta nada de selección', () => {
		wrapper = mount(MediaCard, { props: { item: anItem, selected: true } });

		expect(thumb(wrapper).classes()).not.toContain('border-primary');
		expect(circle(wrapper).exists()).toBe(false);
	});

	test('en modo selección el clic sigue emitiendo click con el elemento', async () => {
		wrapper = mount(MediaCard, { props: { item: anItem, selectable: true } });

		await wrapper.find('button').trigger('click');

		expect(wrapper.emitted('click')?.[0]).toEqual([anItem]);
	});
});


describe('MediaCard en el culling por teclado', () => {
	const marks = (w: VueWrapper) => w.findAllComponents(Badge).filter((b) => b.props('variant') === 'solid');

	test('sin marca no dibuja la insignia de culling', () => {
		wrapper = mountCard();

		expect(marks(wrapper)).toHaveLength(0);
	});

	test('elegida muestra la insignia de éxito con el tilde', () => {
		wrapper = mount(MediaCard, { props: { item: anItem, mark: 'pick' } });

		const [badge] = marks(wrapper);
		expect(marks(wrapper)).toHaveLength(1);
		expect(badge?.props('tone')).toBe('success');
		const icon = badge?.findComponent(ThemeIcon);
		expect(icon?.props('name')).toBe('object-select');
		expect(icon?.props('alt')).toBe('components.mediaCard.picked');
	});

	test('rechazada muestra la insignia de error con la cruz', () => {
		wrapper = mount(MediaCard, { props: { item: anItem, mark: 'reject' } });

		const [badge] = marks(wrapper);
		expect(marks(wrapper)).toHaveLength(1);
		expect(badge?.props('tone')).toBe('error');
		const icon = badge?.findComponent(ThemeIcon);
		expect(icon?.props('name')).toBe('edit-delete');
		expect(icon?.props('alt')).toBe('components.mediaCard.rejected');
	});

	test('con el foco del teclado lleva el anillo del esquema', () => {
		wrapper = mount(MediaCard, { props: { item: anItem, focused: true } });

		expect(wrapper.find('button').classes()).toContain('ring-ui-focus');
	});

	test('sin el foco no lleva anillo', () => {
		wrapper = mountCard();

		expect(wrapper.find('button').classes()).not.toContain('ring-ui-focus');
	});

	test('con puntaje muestra la estrella y el número', () => {
		wrapper = mount(MediaCard, { props: { item: { ...anItem, rating: 4 } } });

		const badge = wrapper.findAllComponents(Badge).find((b) => b.text().includes('4'));
		expect(badge).toBeDefined();
		expect(badge?.findComponent(ThemeIcon).props('name')).toBe('starred');
	});

	test('sin puntaje, o con puntaje 0, no muestra la estrella', () => {
		wrapper = mountCard();
		expect(wrapper.findAllComponents(ThemeIcon).some((i) => i.props('name') === 'starred')).toBe(false);
		wrapper.unmount();

		wrapper = mountCard({ rating: 0 });
		expect(wrapper.findAllComponents(ThemeIcon).some((i) => i.props('name') === 'starred')).toBe(false);
	});
});
