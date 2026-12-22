import { afterEach, describe, expect, test } from 'bun:test';
import { usePhotoMetadata } from '@/composables/usePhotoMetadata';
import { argumentosDe, olvidarTodo, responderInvoke } from './dobles';

afterEach(olvidarTodo);

describe('usePhotoMetadata', () => {
	test('pide los metadatos del archivo y los devuelve', async () => {
		const meta = { cameraMake: 'Canon', fileSize: 10 };
		responderInvoke('photo_metadata', meta);

		const result = await usePhotoMetadata().loadMetadata('/fotos/a.jpg');

		expect(result).toEqual(meta as never);
		expect(argumentosDe('photo_metadata')).toEqual([{ path: '/fotos/a.jpg' }]);
	});

	test('si el comando falla devuelve null en silencio, sin tirar', async () => {
		responderInvoke('photo_metadata', new Error('no se pudo leer'));

		expect(await usePhotoMetadata().loadMetadata('/fotos/a.jpg')).toBeNull();
	});

	test('si el backend no responde nada devuelve null', async () => {
		expect(await usePhotoMetadata().loadMetadata('/fotos/a.jpg')).toBeNull();
	});
});
