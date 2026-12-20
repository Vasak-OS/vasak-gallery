/**
 * Qué ruta se muestra a tamaño completo según el formato (#82, seguimiento de
 * #61): WebKitGTK no decodifica HEIC/HEIF/AVIF ni los RAW, así que para esos
 * formatos se cae a la miniatura ya decodificada por el backend.
 */

import { describe, expect, test } from 'bun:test';
import { fileExtension, fullViewPath, needsDecodedPreview } from '@/tools/image-formats';
import type { MediaItem } from '@/types/gallery';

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

describe('formatos que WebKit no decodifica', () => {
	test.each(['heic', 'heif', 'avif', 'dng', 'cr2', 'nef', 'arw'])(
		'una imagen .%s cae a la miniatura',
		(ext) => {
			const item = anItem(`foto.${ext}`);

			expect(needsDecodedPreview(item)).toBe(true);
			expect(fullViewPath(item)).toBe(item.thumbnail_path);
		}
	);

	test.each(['HEIC', 'DNG', 'Avif', 'ArW'])(
		'la detección no distingue mayúsculas: .%s también cae a la miniatura',
		(ext) => {
			const item = anItem(`foto.${ext}`);

			expect(needsDecodedPreview(item)).toBe(true);
			expect(fullViewPath(item)).toBe(item.thumbnail_path);
		}
	);
});

describe('formatos que WebKit sí dibuja', () => {
	test.each(['jpg', 'jpeg', 'png', 'webp', 'gif', 'bmp', 'tiff'])(
		'una imagen .%s usa el original',
		(ext) => {
			const item = anItem(`foto.${ext}`);

			expect(needsDecodedPreview(item)).toBe(false);
			expect(fullViewPath(item)).toBe(item.original_path);
		}
	);

	test('un video nunca cae a la miniatura, tenga la extensión que tenga', () => {
		for (const ext of ['mp4', 'webm', 'heic', 'dng']) {
			const item = anItem(`clip.${ext}`, 'video');

			expect(needsDecodedPreview(item)).toBe(false);
			expect(fullViewPath(item)).toBe(item.original_path);
		}
	});
});

describe('fileExtension', () => {
	test('devuelve la extensión en minúscula y sin el punto', () => {
		expect(fileExtension('/a/b/FOTO.HeIc')).toBe('heic');
	});

	test('una ruta sin punto da cadena vacía', () => {
		expect(fileExtension('')).toBe('');
		expect(fileExtension('/a/b/foto')).toBe('');
		expect(fileExtension('foto')).toBe('');
	});

	test('un archivo oculto sin extensión da cadena vacía', () => {
		expect(fileExtension('/home/pato/.bashrc')).toBe('');
	});

	test('un punto en una carpeta no confunde la extensión', () => {
		expect(fileExtension('/una.carpeta/foto.heic')).toBe('heic');
		expect(fileExtension('/una.carpeta/foto')).toBe('');
	});
});

describe('una imagen sin extensión', () => {
	test('usa el original: no cae a la miniatura', () => {
		const item = anItem('foto');

		expect(needsDecodedPreview(item)).toBe(false);
		expect(fullViewPath(item)).toBe(item.original_path);
	});

	test('con un punto sólo en la carpeta, también usa el original', () => {
		const item = { ...anItem('foto'), original_path: '/una.heic/foto' };

		expect(fullViewPath(item)).toBe(item.original_path);
	});
});
