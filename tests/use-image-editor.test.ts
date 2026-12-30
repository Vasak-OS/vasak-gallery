/**
 * La edición no destructiva: las funciones puras de `useImageEditor` (normalizar,
 * armar el CSS de la vista previa, mover el recorte, el historial) y el
 * composable que las orquesta contra los comandos `get_edits` / `set_edits`.
 */

import { afterEach, describe, expect, test } from 'bun:test';
import {
	canRedo,
	canUndo,
	centeredCropForAspect,
	clampFactor,
	clampStraighten,
	containedRect,
	CROP_FULL,
	cropToPixels,
	cssFilter,
	cssTransform,
	DEFAULT_EDITS,
	factorToSlider,
	historyInit,
	historyPush,
	historyRedo,
	historyUndo,
	isIdentity,
	normalizeCrop,
	normalizeEdits,
	pointToFraction,
	resizeCropByHandle,
	rotateLeft,
	rotateRight,
	sliderToFactor,
	snapRotation,
	useImageEditor,
} from '@/composables/useImageEditor';
import type { EditSettings } from '@/types/gallery';
import { argumentosDe, diferirInvoke, olvidarTodo, responderInvoke } from './dobles';

afterEach(() => olvidarTodo());

const edits = (parcial: Partial<EditSettings> = {}): EditSettings => ({ ...DEFAULT_EDITS, ...parcial });

describe('rotación', () => {
	test('snapRotation lleva cualquier valor al múltiplo de 90 más cercano', () => {
		expect(snapRotation(0)).toBe(0);
		expect(snapRotation(44)).toBe(0);
		expect(snapRotation(46)).toBe(90);
		expect(snapRotation(90)).toBe(90);
		expect(snapRotation(180)).toBe(180);
		expect(snapRotation(270)).toBe(270);
		expect(snapRotation(360)).toBe(0);
		expect(snapRotation(450)).toBe(90);
	});

	test('snapRotation acepta negativos y descarta lo no finito', () => {
		expect(snapRotation(-90)).toBe(270);
		expect(snapRotation(-360)).toBe(0);
		expect(snapRotation(Number.NaN)).toBe(0);
		expect(snapRotation(Number.POSITIVE_INFINITY)).toBe(0);
	});

	test('girar a la derecha suma 90 y da la vuelta', () => {
		expect(rotateRight(0)).toBe(90);
		expect(rotateRight(90)).toBe(180);
		expect(rotateRight(270)).toBe(0);
	});

	test('girar a la izquierda resta 90 y da la vuelta', () => {
		expect(rotateLeft(0)).toBe(270);
		expect(rotateLeft(90)).toBe(0);
		expect(rotateLeft(180)).toBe(90);
	});

	test('cuatro giros a la derecha vuelven al punto de partida', () => {
		let r = 0;
		for (let i = 0; i < 4; i++) r = rotateRight(r);
		expect(r).toBe(0);
	});
});

describe('factores y enderezado', () => {
	test('clampFactor acota a [0, 2] y lo no finito cae al neutro', () => {
		expect(clampFactor(-1)).toBe(0);
		expect(clampFactor(0.5)).toBe(0.5);
		expect(clampFactor(5)).toBe(2);
		expect(clampFactor(Number.NaN)).toBe(1);
		expect(clampFactor(Number.POSITIVE_INFINITY)).toBe(1);
	});

	test('clampStraighten acota a ±45 y lo no finito cae a cero', () => {
		expect(clampStraighten(100)).toBe(45);
		expect(clampStraighten(-100)).toBe(-45);
		expect(clampStraighten(12.5)).toBe(12.5);
		expect(clampStraighten(Number.NaN)).toBe(0);
	});

	test('el deslizador −100..100 mapea a 0..2 con 1 en el centro', () => {
		expect(sliderToFactor(-100)).toBe(0);
		expect(sliderToFactor(0)).toBe(1);
		expect(sliderToFactor(100)).toBe(2);
		expect(sliderToFactor(500)).toBe(2);
		expect(factorToSlider(0)).toBe(-100);
		expect(factorToSlider(1)).toBe(0);
		expect(factorToSlider(2)).toBe(100);
	});

	test('deslizador → factor → deslizador es de ida y vuelta', () => {
		for (const s of [-100, -73, -1, 0, 1, 42, 100]) {
			expect(factorToSlider(sliderToFactor(s))).toBe(s);
		}
	});
});

describe('normalizeCrop', () => {
	test('sin recorte o con el cuadro entero no hay recorte', () => {
		expect(normalizeCrop(null)).toBeNull();
		expect(normalizeCrop(undefined)).toBeNull();
		expect(normalizeCrop({ ...CROP_FULL })).toBeNull();
	});

	test('acota cada borde a [0, 1]', () => {
		expect(normalizeCrop({ left: -0.5, top: 0.2, right: 0.8, bottom: 2 })).toEqual({
			left: 0,
			top: 0.2,
			right: 0.8,
			bottom: 1,
		});
	});

	test('ordena bordes cruzados', () => {
		expect(normalizeCrop({ left: 0.8, top: 0.7, right: 0.2, bottom: 0.1 })).toEqual({
			left: 0.2,
			top: 0.1,
			right: 0.8,
			bottom: 0.7,
		});
	});

	test('abre un recorte degenerado al tamaño mínimo', () => {
		const c = normalizeCrop({ left: 0.5, top: 0.5, right: 0.5, bottom: 0.5 });
		expect(c?.right).toBeCloseTo(0.51);
		expect(c?.bottom).toBeCloseTo(0.51);
	});

	test('un recorte degenerado pegado al borde se abre hacia adentro', () => {
		const c = normalizeCrop({ left: 1, top: 1, right: 1, bottom: 1 });
		expect(c?.left).toBeCloseTo(0.99);
		expect(c?.right).toBe(1);
		expect(c?.top).toBeCloseTo(0.99);
		expect(c?.bottom).toBe(1);
	});
});

describe('normalizeEdits e isIdentity', () => {
	test('lo neutro es identidad', () => {
		expect(isIdentity(DEFAULT_EDITS)).toBe(true);
		expect(isIdentity(edits({ rotation: 360 }))).toBe(true);
		expect(isIdentity(edits({ crop: { ...CROP_FULL } }))).toBe(true);
	});

	test('cualquier cambio real deja de ser identidad', () => {
		expect(isIdentity(edits({ rotation: 90 }))).toBe(false);
		expect(isIdentity(edits({ straighten: 3 }))).toBe(false);
		expect(isIdentity(edits({ brightness: 1.2 }))).toBe(false);
		expect(isIdentity(edits({ contrast: 0.8 }))).toBe(false);
		expect(isIdentity(edits({ saturation: 0 }))).toBe(false);
		expect(isIdentity(edits({ autoExposure: true }))).toBe(false);
		expect(isIdentity(edits({ autoColor: true }))).toBe(false);
		expect(isIdentity(edits({ whiteBalance: true }))).toBe(false);
		expect(isIdentity(edits({ crop: { left: 0.1, top: 0, right: 1, bottom: 1 } }))).toBe(false);
	});

	test('normaliza todos los campos a la vez', () => {
		const n = normalizeEdits({
			rotation: 450,
			straighten: 99,
			crop: { left: 0, top: 0, right: 1, bottom: 1 },
			brightness: 9,
			contrast: -3,
			saturation: Number.NaN,
		});
		expect(n).toEqual({
			rotation: 90,
			straighten: 45,
			crop: null,
			brightness: 2,
			contrast: 0,
			saturation: 1,
			autoExposure: false,
			autoColor: false,
			whiteBalance: false,
		});
	});
});

describe('CSS de la vista previa', () => {
	test('cssFilter usa las mismas funciones que el render', () => {
		expect(cssFilter(DEFAULT_EDITS)).toBe('brightness(1) contrast(1) saturate(1)');
		expect(cssFilter(edits({ brightness: 1.5, contrast: 0.5, saturation: 2 }))).toBe(
			'brightness(1.5) contrast(0.5) saturate(2)'
		);
	});

	test('cssFilter acota antes de armar el string', () => {
		expect(cssFilter(edits({ brightness: 10 }))).toBe('brightness(2) contrast(1) saturate(1)');
	});

	test('cssTransform suma rotación y enderezado', () => {
		expect(cssTransform(DEFAULT_EDITS)).toBe('rotate(0deg)');
		expect(cssTransform(edits({ rotation: 90, straighten: 5 }))).toBe('rotate(95deg)');
		expect(cssTransform(edits({ rotation: 270, straighten: -10 }))).toBe('rotate(260deg)');
	});
});

describe('geometría del recorte', () => {
	test('containedRect centra una imagen más ancha tocando los lados', () => {
		expect(containedRect(200, 200, 2)).toEqual({ x: 0, y: 50, width: 200, height: 100 });
	});

	test('containedRect centra una imagen más alta tocando arriba y abajo', () => {
		expect(containedRect(200, 200, 0.5)).toEqual({ x: 50, y: 0, width: 100, height: 200 });
	});

	test('containedRect con datos inválidos devuelve el área entera', () => {
		expect(containedRect(100, 50, 0)).toEqual({ x: 0, y: 0, width: 100, height: 50 });
		expect(containedRect(100, 50, Number.NaN)).toEqual({ x: 0, y: 0, width: 100, height: 50 });
		expect(containedRect(0, 0, 1)).toEqual({ x: 0, y: 0, width: 0, height: 0 });
	});

	test('cropToPixels lleva fracciones a píxeles dentro de la imagen', () => {
		const rect = { x: 10, y: 20, width: 200, height: 100 };
		expect(cropToPixels({ left: 0.25, top: 0.5, right: 0.75, bottom: 1 }, rect)).toEqual({
			x: 60,
			y: 70,
			width: 100,
			height: 50,
		});
	});

	test('pointToFraction acota al interior de la imagen', () => {
		const rect = { x: 10, y: 20, width: 200, height: 100 };
		expect(pointToFraction(110, 70, rect)).toEqual({ fx: 0.5, fy: 0.5 });
		expect(pointToFraction(-50, 500, rect)).toEqual({ fx: 0, fy: 1 });
		expect(pointToFraction(5, 5, { x: 0, y: 0, width: 0, height: 0 })).toEqual({ fx: 0, fy: 0 });
	});
});

describe('resizeCropByHandle', () => {
	const base = { left: 0.2, top: 0.2, right: 0.8, bottom: 0.8 };

	test('cada asa de borde mueve sólo su borde', () => {
		expect(resizeCropByHandle(base, 'w', 0.1, 0.5)).toEqual({ ...base, left: 0.1 });
		expect(resizeCropByHandle(base, 'e', 0.9, 0.5)).toEqual({ ...base, right: 0.9 });
		expect(resizeCropByHandle(base, 'n', 0.5, 0.1)).toEqual({ ...base, top: 0.1 });
		expect(resizeCropByHandle(base, 's', 0.5, 0.9)).toEqual({ ...base, bottom: 0.9 });
	});

	test('cada asa de esquina mueve sus dos bordes', () => {
		expect(resizeCropByHandle(base, 'nw', 0.1, 0.15)).toEqual({ left: 0.1, top: 0.15, right: 0.8, bottom: 0.8 });
		expect(resizeCropByHandle(base, 'ne', 0.9, 0.15)).toEqual({ left: 0.2, top: 0.15, right: 0.9, bottom: 0.8 });
		expect(resizeCropByHandle(base, 'se', 0.9, 0.95)).toEqual({ left: 0.2, top: 0.2, right: 0.9, bottom: 0.95 });
		expect(resizeCropByHandle(base, 'sw', 0.1, 0.95)).toEqual({ left: 0.1, top: 0.2, right: 0.8, bottom: 0.95 });
	});

	test('no deja que un borde cruce al opuesto: respeta el mínimo', () => {
		expect(resizeCropByHandle(base, 'w', 0.95, 0.5).left).toBeCloseTo(0.79);
		expect(resizeCropByHandle(base, 'e', 0.05, 0.5).right).toBeCloseTo(0.21);
		expect(resizeCropByHandle(base, 'n', 0.5, 0.95).top).toBeCloseTo(0.79);
		expect(resizeCropByHandle(base, 's', 0.5, 0.05).bottom).toBeCloseTo(0.21);
	});

	test('acota el punto a [0, 1]', () => {
		expect(resizeCropByHandle(base, 'se', 5, 5)).toEqual({ ...base, right: 1, bottom: 1 });
		expect(resizeCropByHandle(base, 'nw', -5, -5)).toEqual({ ...base, left: 0, top: 0 });
	});

	test('move traslada el recorte conservando su tamaño', () => {
		const c = resizeCropByHandle(base, 'move', 0.5, 0.5);
		expect(c.left).toBeCloseTo(0.2);
		expect(c.right - c.left).toBeCloseTo(0.6);
		expect(c.bottom - c.top).toBeCloseTo(0.6);
	});

	test('move no se pasa de los bordes del cuadro', () => {
		const c = resizeCropByHandle(base, 'move', 5, 5);
		expect(c.right).toBeCloseTo(1);
		expect(c.bottom).toBeCloseTo(1);
		expect(c.left).toBeCloseTo(0.4);
		const d = resizeCropByHandle(base, 'move', -5, -5);
		expect(d.left).toBe(0);
		expect(d.top).toBe(0);
		expect(d.right).toBeCloseTo(0.6);
	});
});

describe('centeredCropForAspect', () => {
	test('1:1 sobre una foto apaisada es más angosto en fracción horizontal', () => {
		const c = centeredCropForAspect(1, 2);
		expect(c.top).toBe(0);
		expect(c.bottom).toBe(1);
		expect(c.left).toBeCloseTo(0.25);
		expect(c.right).toBeCloseTo(0.75);
	});

	test('una proporción más ancha que la foto recorta arriba y abajo', () => {
		const c = centeredCropForAspect(2, 1);
		expect(c.left).toBe(0);
		expect(c.right).toBe(1);
		expect(c.top).toBeCloseTo(0.25);
		expect(c.bottom).toBeCloseTo(0.75);
	});

	test('la misma proporción que la foto cubre todo el cuadro', () => {
		expect(centeredCropForAspect(1.5, 1.5)).toEqual(CROP_FULL);
	});

	test('con datos inválidos devuelve el cuadro entero', () => {
		expect(centeredCropForAspect(0, 1)).toEqual(CROP_FULL);
		expect(centeredCropForAspect(1, Number.NaN)).toEqual(CROP_FULL);
		expect(centeredCropForAspect(Number.NaN, 1)).toEqual(CROP_FULL);
	});

	test('devuelve una copia: no comparte el objeto de CROP_FULL', () => {
		const c = centeredCropForAspect(0, 1);
		expect(c).not.toBe(CROP_FULL);
	});
});

describe('historial', () => {
	test('arranca sin nada que deshacer ni rehacer', () => {
		const h = historyInit(1);
		expect(canUndo(h)).toBe(false);
		expect(canRedo(h)).toBe(false);
	});

	test('push, undo y redo recorren los estados', () => {
		let h = historyInit(1);
		h = historyPush(h, 2);
		h = historyPush(h, 3);
		expect(h.present).toBe(3);
		expect(canUndo(h)).toBe(true);

		h = historyUndo(h);
		expect(h.present).toBe(2);
		expect(canRedo(h)).toBe(true);

		h = historyUndo(h);
		expect(h.present).toBe(1);
		expect(canUndo(h)).toBe(false);

		h = historyRedo(h);
		h = historyRedo(h);
		expect(h.present).toBe(3);
		expect(canRedo(h)).toBe(false);
	});

	test('un valor igual al presente no agrega un paso', () => {
		const h = historyInit({ a: 1 });
		expect(historyPush(h, { a: 1 })).toBe(h);
	});

	test('un cambio nuevo descarta lo rehecho', () => {
		let h = historyPush(historyInit(1), 2);
		h = historyUndo(h);
		expect(canRedo(h)).toBe(true);
		h = historyPush(h, 9);
		expect(canRedo(h)).toBe(false);
		expect(h.past).toEqual([1]);
	});

	test('deshacer o rehacer en los extremos no hace nada', () => {
		const h = historyInit(1);
		expect(historyUndo(h)).toBe(h);
		expect(historyRedo(h)).toBe(h);
	});
});

describe('useImageEditor', () => {
	test('load trae lo guardado y lo deja normalizado y sin cambios pendientes', async () => {
		responderInvoke('get_edits', edits({ rotation: 90, brightness: 5 }));
		const ed = useImageEditor();

		await ed.load('/fotos/a.jpg');

		expect(argumentosDe('get_edits')).toEqual([{ path: '/fotos/a.jpg' }]);
		expect(ed.current.value.rotation).toBe(90);
		expect(ed.current.value.brightness).toBe(2);
		expect(ed.hasEdits.value).toBe(true);
		expect(ed.isDirty.value).toBe(false);
		expect(ed.undoable.value).toBe(false);
	});

	test('si load falla vuelve a lo neutro', async () => {
		responderInvoke('get_edits', new Error('boom'));
		const ed = useImageEditor();

		await ed.load('/fotos/a.jpg');

		expect(ed.hasEdits.value).toBe(false);
		expect(ed.isDirty.value).toBe(false);
	});

	test('si load falla el editor queda bloqueado y no guarda ni edita', async () => {
		responderInvoke('get_edits', new Error('boom'));
		const ed = useImageEditor();

		await ed.load('/fotos/a.jpg');

		expect(ed.loadError.value).toBe(true);
		expect(ed.busy.value).toBe(true);
		expect(await ed.save('/fotos/a.jpg')).toBe(false);
		expect(argumentosDe('set_edits')).toEqual([]);

		ed.turnRight();
		ed.setBrightnessSlider(30);
		ed.undo();
		ed.redo();
		ed.reset();
		expect(ed.current.value).toEqual(DEFAULT_EDITS);
		expect(ed.isDirty.value).toBe(false);
		expect(ed.undoable.value).toBe(false);
	});

	test('una carga posterior que sale bien limpia el error y vuelve a habilitar', async () => {
		responderInvoke('get_edits', new Error('boom'));
		const ed = useImageEditor();
		await ed.load('/fotos/a.jpg');
		expect(ed.loadError.value).toBe(true);

		responderInvoke('get_edits', edits({ rotation: 90 }));
		await ed.load('/fotos/a.jpg');

		expect(ed.loadError.value).toBe(false);
		expect(ed.busy.value).toBe(false);
		ed.turnRight();
		expect(ed.current.value.rotation).toBe(180);
	});

	test('cada interruptor automático cambia sólo su campo y una segunda llamada lo apaga', async () => {
		const casos = [
			['toggleAutoExposure', 'autoExposure'],
			['toggleAutoColor', 'autoColor'],
			['toggleWhiteBalance', 'whiteBalance'],
		] as const;
		for (const [toggle, campo] of casos) {
			responderInvoke('get_edits', DEFAULT_EDITS);
			const ed = useImageEditor();
			await ed.load('/fotos/a.jpg');

			ed[toggle]();
			expect(ed.current.value).toEqual({ ...DEFAULT_EDITS, [campo]: true });
			expect(ed.isDirty.value).toBe(true);
			expect(ed.hasEdits.value).toBe(true);

			ed[toggle]();
			expect(ed.current.value).toEqual(DEFAULT_EDITS);
			expect(ed.isDirty.value).toBe(false);
		}
	});

	test('editar marca cambios pendientes y permite deshacer y rehacer', async () => {
		responderInvoke('get_edits', DEFAULT_EDITS);
		const ed = useImageEditor();
		await ed.load('/fotos/a.jpg');

		ed.turnRight();
		expect(ed.current.value.rotation).toBe(90);
		expect(ed.isDirty.value).toBe(true);
		expect(ed.undoable.value).toBe(true);

		ed.turnLeft();
		expect(ed.current.value.rotation).toBe(0);
		expect(ed.isDirty.value).toBe(false);

		ed.undo();
		expect(ed.current.value.rotation).toBe(90);
		expect(ed.redoable.value).toBe(true);
		ed.redo();
		expect(ed.current.value.rotation).toBe(0);
	});

	test('los setters acotan y convierten los deslizadores', () => {
		const ed = useImageEditor();

		ed.setStraighten(100);
		ed.setBrightnessSlider(50);
		ed.setContrastSlider(-100);
		ed.setSaturationSlider(100);
		ed.setRotation(450);

		expect(ed.current.value).toEqual({
			rotation: 90,
			straighten: 45,
			crop: null,
			brightness: 1.5,
			contrast: 0,
			saturation: 2,
			autoExposure: false,
			autoColor: false,
			whiteBalance: false,
		});
	});

	test('setCrop normaliza, y un recorte entero equivale a ninguno; clearCrop lo quita', () => {
		const ed = useImageEditor();

		ed.setCrop({ left: 0.1, top: 0.1, right: 0.9, bottom: 0.9 });
		expect(ed.current.value.crop).toEqual({ left: 0.1, top: 0.1, right: 0.9, bottom: 0.9 });

		ed.setCrop({ ...CROP_FULL });
		expect(ed.current.value.crop).toBeNull();

		ed.setCrop({ left: 0.1, top: 0.1, right: 0.9, bottom: 0.9 });
		ed.clearCrop();
		expect(ed.current.value.crop).toBeNull();
	});

	test('reset vuelve al original y se puede deshacer', () => {
		const ed = useImageEditor();
		ed.setBrightnessSlider(30);
		ed.reset();
		expect(ed.hasEdits.value).toBe(false);
		ed.undo();
		expect(ed.current.value.brightness).toBeCloseTo(1.3);
	});

	test('save manda los parámetros normalizados y adopta lo que devuelve el backend', async () => {
		responderInvoke('set_edits', edits({ rotation: 90 }));
		const ed = useImageEditor();
		ed.setRotation(90);

		const ok = await ed.save('/fotos/a.jpg');

		expect(ok).toBe(true);
		expect(argumentosDe('set_edits')).toEqual([
			{
				path: '/fotos/a.jpg',
				settings: edits({ rotation: 90 }),
				base: edits(),
			},
		]);
		expect(ed.isDirty.value).toBe(false);
		expect(ed.undoable.value).toBe(false);
		expect(ed.isSaving.value).toBe(false);
	});

	test('save manda como base el valor crudo que devolvió get_edits, no el normalizado por JS', async () => {
		// Un recorte más angosto que MIN_CROP: normalizeEdits lo ensancha.
		const crudo = edits({ crop: { left: 0.5, top: 0.1, right: 0.503, bottom: 0.9 } });
		expect(normalizeEdits(crudo)).not.toEqual(crudo);
		responderInvoke('get_edits', crudo);
		responderInvoke('set_edits', edits({ rotation: 180 }));
		const ed = useImageEditor();
		await ed.load('/fotos/a.jpg');
		ed.setRotation(180);

		await ed.save('/fotos/a.jpg');

		const [args] = argumentosDe('set_edits') as { base: EditSettings }[];
		expect(args.base).toEqual(crudo);
		expect(args.base).not.toEqual(normalizeEdits(crudo));
	});

	test('tras guardar, la baseline del próximo guardado es el valor crudo que devolvió set_edits', async () => {
		const crudo = edits({ rotation: 90, crop: { left: 0.5, top: 0.1, right: 0.503, bottom: 0.9 } });
		expect(normalizeEdits(crudo)).not.toEqual(crudo);
		responderInvoke('set_edits', crudo);
		const ed = useImageEditor();
		ed.setRotation(90);
		await ed.save('/fotos/a.jpg');

		ed.setRotation(180);
		await ed.save('/fotos/a.jpg');

		const llamadas = argumentosDe('set_edits') as { base: EditSettings }[];
		expect(llamadas.length).toBe(2);
		expect(llamadas[1].base).toEqual(crudo);
	});

	test('mientras guarda, isSaving está activo', async () => {
		const set = diferirInvoke('set_edits');
		const ed = useImageEditor();
		ed.setRotation(90);

		const pendiente = ed.save('/fotos/a.jpg');
		expect(ed.isSaving.value).toBe(true);
		set.resolver(0, edits({ rotation: 90 }));
		await pendiente;

		expect(ed.isSaving.value).toBe(false);
	});

	test('si save falla devuelve false y conserva los cambios pendientes', async () => {
		responderInvoke('set_edits', new Error('disco lleno'));
		const ed = useImageEditor();
		ed.setRotation(90);

		const ok = await ed.save('/fotos/a.jpg');

		expect(ok).toBe(false);
		expect(ed.isDirty.value).toBe(true);
		expect(ed.isSaving.value).toBe(false);
	});

	test('una carga vieja que vuelve después de otra no se aplica', async () => {
		const get = diferirInvoke('get_edits');
		const ed = useImageEditor();

		const a = ed.load('/fotos/a.jpg');
		const b = ed.load('/fotos/b.jpg');
		get.resolver(1, edits({ rotation: 180 })); // B vuelve primero
		await b;
		get.resolver(0, edits({ rotation: 90 })); // A vuelve tarde
		await a;

		expect(ed.current.value.rotation).toBe(180);
		expect(ed.isDirty.value).toBe(false);
		expect(ed.undoable.value).toBe(false);
	});

	test('una carga vieja que falla tarde no pisa la vigente ni destraba isLoading', async () => {
		const get = diferirInvoke('get_edits');
		const ed = useImageEditor();

		const a = ed.load('/fotos/a.jpg');
		const b = ed.load('/fotos/b.jpg');
		get.rechazar(0);
		await a;
		expect(ed.isLoading.value).toBe(true);
		get.resolver(1, edits({ rotation: 270 }));
		await b;

		expect(ed.current.value.rotation).toBe(270);
		expect(ed.isLoading.value).toBe(false);
	});

	test('isLoading está activo mientras carga y baja al terminar la carga vigente', async () => {
		const get = diferirInvoke('get_edits');
		const ed = useImageEditor();
		expect(ed.isLoading.value).toBe(false);

		const p = ed.load('/fotos/a.jpg');
		expect(ed.isLoading.value).toBe(true);
		expect(ed.busy.value).toBe(true);
		get.resolver(0, edits());
		await p;

		expect(ed.isLoading.value).toBe(false);
		expect(ed.busy.value).toBe(false);
	});

	test('durante la carga no se aceptan cambios; al terminar sí', async () => {
		const get = diferirInvoke('get_edits');
		const ed = useImageEditor();
		const p = ed.load('/fotos/a.jpg');

		ed.turnRight();
		ed.setBrightnessSlider(40);
		ed.setStraighten(10);
		ed.setCrop({ left: 0.1, top: 0.1, right: 0.9, bottom: 0.9 });
		expect(ed.current.value).toEqual(DEFAULT_EDITS);
		expect(ed.undoable.value).toBe(false);
		ed.undo();
		ed.redo();
		ed.reset();
		expect(ed.undoable.value).toBe(false);

		get.resolver(0, edits());
		await p;
		ed.turnRight();
		expect(ed.current.value.rotation).toBe(90);
	});

	test('durante el guardado no se aceptan cambios, undo ni redo', async () => {
		const set = diferirInvoke('set_edits');
		const ed = useImageEditor();
		ed.setRotation(90);
		ed.setBrightnessSlider(10);
		ed.undo();
		const antes = { ...ed.current.value };

		const p = ed.save('/fotos/a.jpg');
		ed.turnRight();
		ed.setContrastSlider(30);
		expect(ed.current.value).toEqual(antes);
		ed.undo();
		ed.redo();
		ed.reset();
		expect(ed.current.value).toEqual(antes);
		expect(ed.redoable.value).toBe(true);

		set.resolver(0, edits({ rotation: 90 }));
		await p;
		ed.turnRight();
		expect(ed.current.value.rotation).toBe(180);
	});

	test('save no hace nada y devuelve false mientras carga', async () => {
		const get = diferirInvoke('get_edits');
		const ed = useImageEditor();
		const p = ed.load('/fotos/a.jpg');

		const ok = await ed.save('/fotos/a.jpg');

		expect(ok).toBe(false);
		expect(argumentosDe('set_edits')).toEqual([]);
		get.resolver(0, edits());
		await p;
	});

	test('save no hace nada y devuelve false durante otro guardado', async () => {
		const set = diferirInvoke('set_edits');
		const ed = useImageEditor();
		ed.setRotation(90);

		const primero = ed.save('/fotos/a.jpg');
		const segundo = await ed.save('/fotos/a.jpg');

		expect(segundo).toBe(false);
		expect(argumentosDe('set_edits').length).toBe(1);
		set.resolver(0, edits({ rotation: 90 }));
		expect(await primero).toBe(true);
	});
});
