/**
 * Los álbumes en el lado de la interfaz: el nombre canónico que se valida antes
 * de pedir nada (reflejo del backend) y los comandos que se mandan, con los
 * nombres de argumentos que el backend espera (`albumId`, `mediaIds`).
 */
import { afterEach, describe, expect, test } from 'bun:test';
import { normalizeAlbumName, useAlbums } from '@/composables/useAlbums';
import { argumentosDe, olvidarTodo, responderInvoke } from './dobles';

afterEach(() => {
	olvidarTodo();
});

describe('normalizeAlbumName', () => {
	test('recorta los extremos', () => {
		expect(normalizeAlbumName('  Viaje  ')).toBe('Viaje');
	});

	test('colapsa los espacios internos a uno solo', () => {
		expect(normalizeAlbumName('Viaje   a    Japón')).toBe('Viaje a Japón');
	});

	test('colapsa también tabuladores y saltos de línea', () => {
		expect(normalizeAlbumName('a\t\nb')).toBe('a b');
	});

	test('con sólo espacios queda vacío: no nombra un álbum', () => {
		expect(normalizeAlbumName('     ')).toBe('');
		expect(normalizeAlbumName('')).toBe('');
	});

	test('conserva mayúsculas y acentos', () => {
		expect(normalizeAlbumName(' Álbum  Ñandú ')).toBe('Álbum Ñandú');
	});
});

describe('los comandos de álbumes', () => {
	test('listAlbums y albumItems devuelven lo que responde el backend', async () => {
		const albums = [{ id: 1, name: 'Viaje', item_count: 2 }];
		responderInvoke('list_albums', albums);
		responderInvoke('album_items', []);
		const { listAlbums, albumItems } = useAlbums();

		expect(await listAlbums()).toEqual(albums);
		expect(await albumItems(1)).toEqual([]);
		expect(argumentosDe('album_items')).toEqual([{ albumId: 1 }]);
	});

	test('crear, renombrar y borrar mandan el nombre y el id', async () => {
		responderInvoke('create_album', { id: 5, name: 'Nuevo', item_count: 0 });
		const { createAlbum, renameAlbum, deleteAlbum } = useAlbums();

		const album = await createAlbum('Nuevo');
		await renameAlbum(5, 'Otro');
		await deleteAlbum(5);

		expect(album.id).toBe(5);
		expect(argumentosDe('create_album')).toEqual([{ name: 'Nuevo' }]);
		expect(argumentosDe('rename_album')).toEqual([{ id: 5, name: 'Otro' }]);
		expect(argumentosDe('delete_album')).toEqual([{ id: 5 }]);
	});

	test('agregar y quitar mandan albumId y mediaIds y devuelven el conteo', async () => {
		responderInvoke('add_to_album', 2);
		responderInvoke('remove_from_album', 1);
		const { addToAlbum, removeFromAlbum } = useAlbums();

		expect(await addToAlbum(3, [10, 11])).toBe(2);
		expect(await removeFromAlbum(3, [10])).toBe(1);

		expect(argumentosDe('add_to_album')).toEqual([{ albumId: 3, mediaIds: [10, 11] }]);
		expect(argumentosDe('remove_from_album')).toEqual([{ albumId: 3, mediaIds: [10] }]);
	});

	test('si el backend falla, el error llega a quien llamó', async () => {
		responderInvoke('add_to_album', new Error('No se encontró el álbum 9'));
		const { addToAlbum } = useAlbums();

		await expect(addToAlbum(9, [1])).rejects.toThrow('No se encontró el álbum 9');
	});
});
