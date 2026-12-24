/**
 * El visor con el editor abierto: sus teclas se suspenden (no navega ni marca por
 * detrás, que desmontaría el editor y perdería los cambios sin guardar). Y el
 * editor, mientras carga, deshabilita sus controles y deja el original sin
 * recortar por el ancho máximo del visor.
 */
import { afterEach, describe, expect, test } from 'bun:test';
import { ActionButton } from '@vasakgroup/vue-libvasak';
import { flushPromises, mount, type VueWrapper } from '@vue/test-utils';
import { nextTick } from 'vue';
import ImageEditor from '@/components/ImageEditor.vue';
import Lightbox from '@/components/Lightbox.vue';
import { useCulling } from '@/composables/useCulling';
import { DEFAULT_EDITS } from '@/composables/useImageEditor';
import type { MediaItem } from '@/types/gallery';
import { diferirInvoke, olvidarTodo, responderInvoke } from './dobles';

const makeItem = (id: number): MediaItem => ({
	id,
	original_path: `/home/pato/Imágenes/item-${id}.png`,
	thumbnail_path: `/home/pato/.cache/vasak-gallery/item-${id}.png`,
	media_type: 'image',
	created_at: '2026-09-01T10:00:00Z',
	file_size: 1024,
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

async function press(key: string) {
	const event = new KeyboardEvent('keydown', { key, bubbles: true, cancelable: true });
	document.body.dispatchEvent(event);
	await flushPromises();
	return event;
}

const byIcon = (w: VueWrapper, icon: string) =>
	w.findAllComponents(ActionButton).find((b) => b.props('icon') === icon) as VueWrapper;

describe('el visor con el editor abierto', () => {
	test('las flechas y los atajos de culling no hacen nada mientras se edita', async () => {
		responderInvoke('get_edits', DEFAULT_EDITS);
		responderInvoke('set_rating', undefined);
		const items = [makeItem(1), makeItem(2)];
		const wrapper = mount(Lightbox, {
			props: { isOpen: true, currentItem: items[0], items },
			attachTo: document.body,
		});
		mounted.add(wrapper);
		await flushPromises();

		// Sin editor las teclas sí actúan (control del caso).
		await press('ArrowRight');
		expect(wrapper.emitted('navigate')?.length).toBe(1);

		await byIcon(wrapper, 'tool-crop').trigger('click');
		await nextTick();
		await press('ArrowRight');
		await press('ArrowLeft');
		const p = await press('p');

		expect(wrapper.emitted('navigate')?.length).toBe(1);
		expect(useCulling().markOf(1)).toBeUndefined();
		expect(p.defaultPrevented).toBe(false);
	});
});

describe('el editor mientras carga', () => {
	test('deshabilita los controles, el reset y la imagen no tiene ancho máximo', async () => {
		const get = diferirInvoke('get_edits');
		const wrapper = mount(ImageEditor, {
			props: { path: '/fotos/a.png', imageSrc: 'asset://a.png' },
			attachTo: document.body,
		});
		mounted.add(wrapper);
		await nextTick();

		expect(byIcon(wrapper, 'image-rotate-right').props('disabled')).toBe(true);
		expect(byIcon(wrapper, 'image-rotate-left').props('disabled')).toBe(true);
		expect(byIcon(wrapper, 'edit-clear-all').props('disabled')).toBe(true);
		expect(wrapper.find('img').classes()).toContain('max-w-none');

		get.resolver(0, DEFAULT_EDITS);
		await flushPromises();

		expect(byIcon(wrapper, 'image-rotate-right').props('disabled')).toBe(false);
		// Sin ediciones no hay nada que volver al original.
		expect(byIcon(wrapper, 'edit-clear-all').props('disabled')).toBe(true);
	});

	test('el botón de volver al original se habilita con cualquier edición, no sólo recorte o giro', async () => {
		responderInvoke('get_edits', { ...DEFAULT_EDITS, brightness: 1.5 });
		const wrapper = mount(ImageEditor, {
			props: { path: '/fotos/a.png', imageSrc: 'asset://a.png' },
			attachTo: document.body,
		});
		mounted.add(wrapper);
		await flushPromises();

		expect(byIcon(wrapper, 'edit-clear-all').props('disabled')).toBe(false);
	});
});
