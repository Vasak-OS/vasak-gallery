/**
 * El formateo de los metadatos EXIF del panel de información: lo que se lee es
 * `1/250 s`, `f/2.8`, `ISO 100`, y un dato ausente o inválido no deja un
 * «NaN» ni un «undefined» en pantalla, sino nada.
 */

import { describe, expect, test } from 'bun:test';
import {
	cameraLabel,
	formatAperture,
	formatCoordinate,
	formatDimensions,
	formatExposureTime,
	formatFileSize,
	formatFocalLength,
	formatIso,
	openStreetMapUrl,
} from '@/tools/exif-format';

describe('la cámara', () => {
	test('une marca y modelo', () => {
		expect(cameraLabel('Canon', 'EOS R5')).toBe('Canon EOS R5');
	});

	test('no repite la marca cuando el modelo ya la incluye', () => {
		expect(cameraLabel('Canon', 'Canon EOS R5')).toBe('Canon EOS R5');
		expect(cameraLabel('canon', 'Canon EOS R5')).toBe('Canon EOS R5');
	});

	test('no repite una marca larga cuando el modelo sólo trae su nombre comercial', () => {
		expect(cameraLabel('NIKON CORPORATION', 'NIKON D750')).toBe('NIKON D750');
		expect(cameraLabel('OLYMPUS IMAGING CORP.', 'Olympus E-M1')).toBe('Olympus E-M1');
	});

	test('si el modelo no empieza con la marca, van las dos', () => {
		expect(cameraLabel('SONY', 'ILCE-7M3')).toBe('SONY ILCE-7M3');
		expect(cameraLabel('NIKON CORPORATION', 'Z 6')).toBe('NIKON CORPORATION Z 6');
	});

	test('con uno solo de los dos, muestra ese', () => {
		expect(cameraLabel('Canon', null)).toBe('Canon');
		expect(cameraLabel(null, 'EOS R5')).toBe('EOS R5');
		expect(cameraLabel('  ', 'EOS R5')).toBe('EOS R5');
	});

	test('sin ninguno de los dos no hay cámara', () => {
		expect(cameraLabel(null, null)).toBeNull();
		expect(cameraLabel('', '  ')).toBeNull();
	});
});

describe('el tiempo de exposición', () => {
	test('menos de un segundo se lee como fracción', () => {
		expect(formatExposureTime({ num: 1, denom: 250 })).toBe('1/250 s');
		expect(formatExposureTime({ num: 10, denom: 2500 })).toBe('1/250 s');
	});

	test('un recíproco entero va como fracción, también el de medio segundo', () => {
		expect(formatExposureTime({ num: 1, denom: 2 })).toBe('1/2 s');
	});

	test('si el recíproco no es entero va como fracción reducida, no como decimal que miente', () => {
		expect(formatExposureTime({ num: 4, denom: 5 })).toBe('4/5 s');
		expect(formatExposureTime({ num: 2, denom: 3 })).toBe('2/3 s');
	});

	test('una exposición muy corta que no es 1/N no se redondea a «0 s»', () => {
		expect(formatExposureTime({ num: 2, denom: 125 })).toBe('2/125 s');
	});

	test('la fracción se reduce', () => {
		expect(formatExposureTime({ num: 6, denom: 500 })).toBe('3/250 s');
		expect(formatExposureTime({ num: 8, denom: 10 })).toBe('4/5 s');
	});

	test('un segundo o más se lee como número', () => {
		expect(formatExposureTime({ num: 2, denom: 1 })).toBe('2 s');
		expect(formatExposureTime({ num: 13, denom: 10 })).toBe('1.3 s');
		expect(formatExposureTime({ num: 1, denom: 1 })).toBe('1 s');
	});

	test('un racional inválido o ausente no se muestra', () => {
		expect(formatExposureTime(null)).toBeNull();
		expect(formatExposureTime({ num: 1, denom: 0 })).toBeNull();
		expect(formatExposureTime({ num: 0, denom: 100 })).toBeNull();
	});
});

describe('apertura, ISO y distancia focal', () => {
	test('la apertura lleva la f y sin ceros de más', () => {
		expect(formatAperture(2.8)).toBe('f/2.8');
		expect(formatAperture(4)).toBe('f/4');
	});

	test('el ISO lleva su prefijo', () => {
		expect(formatIso(100)).toBe('ISO 100');
		expect(formatIso(51200)).toBe('ISO 51200');
	});

	test('la distancia focal va en milímetros', () => {
		expect(formatFocalLength(24)).toBe('24 mm');
		expect(formatFocalLength(5.4)).toBe('5.4 mm');
	});

	test('un dato ausente, cero o no finito no se muestra', () => {
		for (const fn of [formatAperture, formatIso, formatFocalLength]) {
			expect(fn(null)).toBeNull();
			expect(fn(0)).toBeNull();
			expect(fn(-1)).toBeNull();
			expect(fn(Number.NaN)).toBeNull();
		}
	});
});

describe('las dimensiones', () => {
	test('van como ancho × alto', () => {
		expect(formatDimensions(4000, 3000)).toBe('4000 × 3000');
	});

	test('si falta una, no se muestran', () => {
		expect(formatDimensions(null, 3000)).toBeNull();
		expect(formatDimensions(4000, null)).toBeNull();
		expect(formatDimensions(0, 0)).toBeNull();
	});
});

describe('el tamaño de archivo', () => {
	test('los bytes no llevan decimales', () => {
		expect(formatFileSize(0)).toBe('0 B');
		expect(formatFileSize(840)).toBe('840 B');
		expect(formatFileSize(1023)).toBe('1023 B');
	});

	test('cada unidad en potencias de 1024', () => {
		expect(formatFileSize(1024)).toBe('1 KB');
		expect(formatFileSize(12.5 * 1024)).toBe('12.5 KB');
		expect(formatFileSize(3.2 * 1024 * 1024)).toBe('3.2 MB');
		expect(formatFileSize(1.5 * 1024 ** 3)).toBe('1.5 GB');
	});

	test('un tamaño negativo o no finito no se muestra', () => {
		expect(formatFileSize(-1)).toBeNull();
		expect(formatFileSize(Number.NaN)).toBeNull();
	});
});

describe('las coordenadas', () => {
	test('el signo elige el hemisferio y se muestra el valor absoluto', () => {
		expect(formatCoordinate(-34.6037, 'N', 'S')).toBe('34.6037° S');
		expect(formatCoordinate(34.6037, 'N', 'S')).toBe('34.6037° N');
		expect(formatCoordinate(-58.3816, 'E', 'O')).toBe('58.3816° O');
		expect(formatCoordinate(58.3816, 'E', 'O')).toBe('58.3816° E');
	});

	test('el cero cuenta como hemisferio positivo', () => {
		expect(formatCoordinate(0, 'N', 'S')).toBe('0.0000° N');
	});

	test('redondea a cuatro decimales', () => {
		expect(formatCoordinate(-34.603712345, 'N', 'S')).toBe('34.6037° S');
	});
});

describe('el enlace al mapa', () => {
	test('centra OpenStreetMap en el punto con un marcador', () => {
		expect(openStreetMapUrl(-34.6037, -58.3816)).toBe(
			'https://www.openstreetmap.org/?mlat=-34.603700&mlon=-58.381600#map=15/-34.603700/-58.381600'
		);
	});
});
