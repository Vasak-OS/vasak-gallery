/**
 * El visor a tamaño completo con los formatos que WebKitGTK no decodifica
 * (#82, seguimiento de #61).
 *
 * Pasarle un HEIC o un RAW crudo al `<img>` lo deja roto; para esos formatos el
 * visor muestra la versión decodificada por el backend (la miniatura). Los
 * formatos que WebKit sí dibuja siguen mostrando el original.
 */

import { afterEach, describe, expect, test } from 'bun:test';
import type { VueWrapper } from '@vue/test-utils';
import { mount } from '@vue/test-utils';
import { nextTick } from 'vue';
import Lightbox from '@/components/Lightbox.vue';
import type { MediaItem } from '@/types/gallery';
import { convertFileSrc, olvidarTodo } from './dobles';

function anItem(file: string, mediaType: MediaItem['media_type'] = 'image'): MediaItem {
	return {
		id: 1,
		original_path: `/home/pato/Imágenes/${file}`,
		thumbnail_path: '/home/pato/.cache/vasak-gallery/1.jpg',
		media_type: mediaType,
		created_at: '2026-09-01T10:00:00Z',
		file_size: 1024,
	};
}

/** El visor se teletransporta al `body`: se desmonta a mano pase lo que pase. */
let wrapper: VueWrapper | null = null;

afterEach(() => {
	wrapper?.unmount();
	wrapper = null;
	for (const leftover of document.body.querySelectorAll('[role="dialog"]')) {
		leftover.parentElement?.remove();
	}
	olvidarTodo();
});

async function openViewer(item: MediaItem) {
	wrapper = mount(Lightbox, {
		props: { isOpen: true, currentItem: item, items: [item] },
		attachTo: document.body,
	});
	await nextTick();
}

const mainImage = () => document.body.querySelector<HTMLImageElement>('[role="dialog"] img');

describe('el visor a tamaño completo', () => {
	test.each(['foto.heic', 'foto.HEIF', 'foto.avif', 'foto.dng', 'foto.CR2', 'foto.nef', 'foto.arw'])(
		'una imagen %s se muestra con la versión decodificada, no con el original roto',
		async (file) => {
			const item = anItem(file);
			await openViewer(item);

			expect(mainImage()?.getAttribute('src')).toBe(convertFileSrc(item.thumbnail_path));
		}
	);

	test.each(['foto.jpg', 'foto.png', 'foto.webp', 'foto.gif'])(
		'una imagen %s sigue mostrando el original',
		async (file) => {
			const item = anItem(file);
			await openViewer(item);

			expect(mainImage()?.getAttribute('src')).toBe(convertFileSrc(item.original_path));
		}
	);

	test('un video usa su original aunque la extensión sea de las no decodificables', async () => {
		const item = anItem('clip.heic', 'video');
		await openViewer(item);

		const video = document.body.querySelector<HTMLVideoElement>('[role="dialog"] video');
		expect(video?.getAttribute('src')).toBe(convertFileSrc(item.original_path));
	});
});
