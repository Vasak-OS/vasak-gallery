import { describe, expect, test } from 'bun:test';
import {
	editableFields,
	effectiveCreatedAt,
	isValidDate,
	isValidTime,
	MAX_OFFSET_SECONDS,
	offsetToSeconds,
	parseCreatedAt,
	precisionOf,
	shiftPreview,
	toCaptureDateInput,
} from '@/composables/useCaptureDate';

const full = { year: 2024, month: 3, day: 15, hour: 10, minute: 30, second: 5 };

describe('parseCreatedAt', () => {
	test('parte una fecha del índice en sus componentes', () => {
		expect(parseCreatedAt('2024-03-15 10:30:05')).toEqual(full);
	});

	test('devuelve null si el formato no es exactamente el del índice', () => {
		expect(parseCreatedAt('2024-03-15T10:30:05')).toBeNull();
		expect(parseCreatedAt('2024-03-15')).toBeNull();
		expect(parseCreatedAt('')).toBeNull();
		expect(parseCreatedAt(' 2024-03-15 10:30:05')).toBeNull();
	});
});

describe('editableFields', () => {
	test('sin precisión fijada se muestran todos los campos', () => {
		expect(editableFields('2024-03-15 10:30:05', null)).toEqual(full);
		expect(editableFields('2024-03-15 10:30:05', undefined)).toEqual(full);
		expect(editableFields('2024-03-15 10:30:05', 'full')).toEqual(full);
	});

	test('con precisión de mes el día queda en blanco', () => {
		expect(editableFields('2024-03-01 00:00:00', 'month')).toMatchObject({
			year: 2024,
			month: 3,
			day: null,
		});
	});

	test('con precisión de año el mes y el día quedan en blanco', () => {
		expect(editableFields('2024-01-01 00:00:00', 'year')).toMatchObject({
			year: 2024,
			month: null,
			day: null,
		});
	});

	test('una fecha que no se puede leer no se puede editar', () => {
		expect(editableFields('basura', 'full')).toBeNull();
	});
});

describe('isValidDate', () => {
	test('acepta fechas completas, sólo mes y sólo año', () => {
		expect(isValidDate(2024, 3, 15)).toBe(true);
		expect(isValidDate(2024, 3, null)).toBe(true);
		expect(isValidDate(2024, null, null)).toBe(true);
	});

	test('un día sin mes no vale', () => {
		expect(isValidDate(2024, null, 15)).toBe(false);
	});

	test('el mes va de 1 a 12', () => {
		expect(isValidDate(2024, 0, null)).toBe(false);
		expect(isValidDate(2024, 13, null)).toBe(false);
		expect(isValidDate(2024, 1.5, null)).toBe(false);
	});

	test('el día tiene que existir en ese mes', () => {
		expect(isValidDate(2024, 4, 31)).toBe(false);
		expect(isValidDate(2024, 4, 30)).toBe(true);
		expect(isValidDate(2024, 1, 0)).toBe(false);
		expect(isValidDate(2024, 1, 32)).toBe(false);
	});

	test('el 29 de febrero sólo existe en año bisiesto', () => {
		expect(isValidDate(2024, 2, 29)).toBe(true);
		expect(isValidDate(2023, 2, 29)).toBe(false);
		expect(isValidDate(1900, 2, 29)).toBe(false);
		expect(isValidDate(2000, 2, 29)).toBe(true);
	});

	test('el año tiene que ser entero', () => {
		expect(isValidDate(2024.5, 1, 1)).toBe(false);
		expect(isValidDate(Number.NaN, null, null)).toBe(false);
	});
});

describe('isValidTime', () => {
	test('acepta los extremos del día', () => {
		expect(isValidTime(0, 0, 0)).toBe(true);
		expect(isValidTime(23, 59, 59)).toBe(true);
	});

	test('rechaza lo que se sale de rango o no es entero', () => {
		expect(isValidTime(24, 0, 0)).toBe(false);
		expect(isValidTime(0, 60, 0)).toBe(false);
		expect(isValidTime(0, 0, 60)).toBe(false);
		expect(isValidTime(-1, 0, 0)).toBe(false);
		expect(isValidTime(1.5, 0, 0)).toBe(false);
	});
});

describe('precisión y fecha efectiva', () => {
	test('la precisión sale de qué campos están presentes', () => {
		expect(precisionOf(full)).toBe('full');
		expect(precisionOf({ ...full, day: null })).toBe('month');
		expect(precisionOf({ ...full, month: null, day: null })).toBe('year');
	});

	test('la fecha efectiva rellena mes y día con 01', () => {
		expect(effectiveCreatedAt(full)).toBe('2024-03-15 10:30:05');
		expect(effectiveCreatedAt({ ...full, day: null, hour: 0, minute: 0, second: 0 })).toBe(
			'2024-03-01 00:00:00'
		);
		expect(
			effectiveCreatedAt({ year: 1987, month: null, day: null, hour: 0, minute: 0, second: 0 })
		).toBe('1987-01-01 00:00:00');
	});

	test('el año se rellena a cuatro dígitos', () => {
		expect(effectiveCreatedAt({ ...full, year: 987 })).toBe('0987-03-15 10:30:05');
	});

	test('el payload del comando lleva los mismos campos', () => {
		expect(toCaptureDateInput(full)).toEqual(full);
		expect(toCaptureDateInput({ ...full, month: null, day: null })).toEqual({
			...full,
			month: null,
			day: null,
		});
	});
});

describe('offsetToSeconds', () => {
	test('suma días, horas, minutos y segundos con signo', () => {
		expect(offsetToSeconds({ days: 1, hours: 2, minutes: 3, seconds: 4 })).toBe(93784);
		expect(offsetToSeconds({ days: -1, hours: 0, minutes: 0, seconds: 0 })).toBe(-86400);
		expect(offsetToSeconds({ days: 0, hours: 3, minutes: -30, seconds: 0 })).toBe(9000);
	});

	test('se recorta a cien años en cada sentido', () => {
		expect(MAX_OFFSET_SECONDS).toBe(100 * 366 * 24 * 3600);
		expect(offsetToSeconds({ days: 1e9, hours: 0, minutes: 0, seconds: 0 })).toBe(MAX_OFFSET_SECONDS);
		expect(offsetToSeconds({ days: -1e9, hours: 0, minutes: 0, seconds: 0 })).toBe(
			-MAX_OFFSET_SECONDS
		);
	});
});

describe('shiftPreview', () => {
	// Los mismos casos y resultados que las pruebas de `shift` en capture_date.rs.
	test('suma horas dentro del mismo día', () => {
		expect(shiftPreview('2024-03-15 10:00:00', 3 * 3600)).toBe('2024-03-15 13:00:00');
	});

	test('cruza el fin de mes', () => {
		expect(shiftPreview('2024-01-31 23:00:00', 2 * 3600)).toBe('2024-02-01 01:00:00');
	});

	test('cruza el fin de año hacia adelante y hacia atrás', () => {
		expect(shiftPreview('2023-12-31 23:59:59', 1)).toBe('2024-01-01 00:00:00');
		expect(shiftPreview('2024-01-01 00:00:00', -1)).toBe('2023-12-31 23:59:59');
	});

	test('respeta el bisiesto', () => {
		expect(shiftPreview('2024-02-28 12:00:00', 86400)).toBe('2024-02-29 12:00:00');
		expect(shiftPreview('2023-02-28 12:00:00', 86400)).toBe('2023-03-01 12:00:00');
	});

	test('un día son siempre 86 400 s: no depende del huso ni del horario de verano', () => {
		const tz = process.env.TZ;
		try {
			for (const zone of ['UTC', 'America/Argentina/Buenos_Aires', 'America/New_York', 'Europe/Madrid']) {
				process.env.TZ = zone;
				// 2024-03-10 es el cambio de horario en Estados Unidos.
				expect(shiftPreview('2024-03-10 01:30:00', 86400)).toBe('2024-03-11 01:30:00');
				expect(shiftPreview('2024-03-31 01:30:00', 86400)).toBe('2024-04-01 01:30:00');
			}
		} finally {
			if (tz === undefined) delete process.env.TZ;
			else process.env.TZ = tz;
		}
	});

	test('un offset cero deja la fecha igual', () => {
		expect(shiftPreview('2024-03-15 10:00:00', 0)).toBe('2024-03-15 10:00:00');
	});

	test('devuelve null si la fecha de partida no se puede leer', () => {
		expect(shiftPreview('no es fecha', 60)).toBeNull();
	});

	test('un offset enorme que se sale del rango de Date devuelve null', () => {
		expect(shiftPreview('2024-03-15 10:00:00', 1e15)).toBeNull();
	});
});

describe('años de dos dígitos y límites del calendario', () => {
	test('un año de dos dígitos es una fecha válida y no se corre a 1900', () => {
		expect(isValidDate(99, 3, 15)).toBe(true);
		expect(isValidDate(50, 2, 28)).toBe(true);
	});

	test('el bisiesto de un año de dos dígitos se calcula con el año real', () => {
		expect(isValidDate(4, 2, 29)).toBe(true);
		expect(isValidDate(50, 2, 29)).toBe(false);
	});

	test('el desplazamiento de un año de dos dígitos no pasa por 1900', () => {
		expect(shiftPreview('0099-03-15 10:00:00', 3600)).toBe('0099-03-15 11:00:00');
		expect(shiftPreview('0099-12-31 23:59:59', 1)).toBe('0100-01-01 00:00:00');
	});

	test('un desplazamiento que pasa del año 9999 no tiene previsualización', () => {
		expect(shiftPreview('9999-12-31 23:59:59', 1)).toBeNull();
	});

	test('un desplazamiento que baja del año 1 no tiene previsualización', () => {
		expect(shiftPreview('0001-01-01 00:00:00', -1)).toBeNull();
	});

	test('en el borde del rango el desplazamiento sigue siendo válido', () => {
		expect(shiftPreview('9999-12-31 23:59:58', 1)).toBe('9999-12-31 23:59:59');
	});
});
