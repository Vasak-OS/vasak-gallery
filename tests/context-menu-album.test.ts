/**
 * El menú contextual de la galería: «Quitar del álbum» sólo se ofrece donde hay
 * un álbum del que quitar (la vista del álbum), no en la galería general.
 */
import { afterEach, describe, expect, test } from 'bun:test';
import { useGalleryContextMenu } from '@/composables/useGalleryContextMenu';
import type { MediaItem } from '@/types/gallery';
import { elegirEnElMenu, menusMostrados, olvidarTodo } from './dobles';

afterEach(() => {
	olvidarTodo();
});

const anItem: MediaItem = {
	id: 4,
	original_path: '/fotos/a.jpg',
	thumbnail_path: '/cache/a.jpg',
	media_type: 'image',
	created_at: '2026-09-20T00:00:00Z',
	file_size: 1,
};

const event = new MouseEvent('contextmenu');

describe('«Quitar del álbum» en el menú contextual', () => {
	test('sin la opción removeFromAlbum no se ofrece', async () => {
		const { showMenu } = useGalleryContextMenu({ open: () => {} });

		await showMenu(event, anItem);

		expect(menusMostrados[0]?.map((e) => e.id)).not.toContain('removeFromAlbum');
	});

	test('con la opción se ofrece, con su etiqueta traducida', async () => {
		const { showMenu } = useGalleryContextMenu({ removeFromAlbum: () => {} });

		await showMenu(event, anItem);

		const entry = menusMostrados[0]?.find((e) => e.id === 'removeFromAlbum');
		expect(entry?.label).toBe('components.contextMenu.removeFromAlbum');
	});

	test('elegirla llama a removeFromAlbum con la foto del clic', async () => {
		const quitadas: MediaItem[] = [];
		const { showMenu } = useGalleryContextMenu({ removeFromAlbum: (i) => void quitadas.push(i) });
		elegirEnElMenu('removeFromAlbum');

		await showMenu(event, anItem);

		expect(quitadas).toEqual([anItem]);
	});

	test('elegir otra entrada no la llama', async () => {
		const quitadas: MediaItem[] = [];
		const { showMenu } = useGalleryContextMenu({ open: () => {}, removeFromAlbum: (i) => void quitadas.push(i) });
		elegirEnElMenu('open');

		await showMenu(event, anItem);

		expect(quitadas).toEqual([]);
	});
});
