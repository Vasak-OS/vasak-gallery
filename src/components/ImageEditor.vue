<script setup lang="ts">
/** biome-ignore-all lint/style/useVueMultiWordComponentNames: ver Lightbox.vue. */
/**
 * Editor de edición no destructiva, como una capa sobre el visor. Permite rotar,
 * enderezar, recortar y ajustar brillo/contraste/saturación de una foto sin tocar
 * el archivo: los parámetros se guardan aparte (sidecar XMP) con el comando
 * `set_edits` y se aplican al mostrar y al exportar.
 *
 * La vista previa se hace por CSS (rotación, enderezado y filtros de color) con la
 * misma semántica que el render del backend, así lo que se ve acá es lo que queda
 * guardado y exportado. Los ajustes **automáticos** (exposición, color y balance de
 * blancos) son la excepción: dependen de las estadísticas de la imagen, no se
 * pueden reproducir en CSS, y se ven al guardar —en el visor y en la exportación,
 * que pasan por el render del backend—. El editor sólo marca cuáles están activos.
 * La lógica —normalizar, historial, matemática del recorte—
 * vive en `useImageEditor` (probada aparte); este componente sólo la cablea a la
 * interfaz, siguiendo el sistema de diseño (forma de Once UI, color del esquema de
 * VasakOS por variables; decisión 8).
 */
import { useI18n } from '@vasakgroup/tauri-plugin-i18n';
import { ActionButton, SegmentedControl, Slider } from '@vasakgroup/vue-libvasak';
import { computed, onBeforeUnmount, onMounted, ref } from 'vue';
import {
	CROP_FULL,
	type CropHandle,
	centeredCropForAspect,
	containedRect,
	cssFilter,
	factorToSlider,
	type PixelRect,
	pointToFraction,
	resizeCropByHandle,
	useImageEditor,
} from '@/composables/useImageEditor';
import type { CropRect } from '@/types/gallery';

const props = defineProps<{
	/** La ruta del archivo original, para `get_edits`/`set_edits`. */
	path: string;
	/** La fuente de la imagen a mostrar (el original, vía `convertFileSrc`). */
	imageSrc: string;
}>();

const emit = defineEmits<{
	close: [];
	/** Las ediciones se guardaron: el visor tiene que refrescar lo que muestra. */
	saved: [];
}>();

const { t } = useI18n();
const editor = useImageEditor();
const {
	current,
	hasEdits,
	isDirty,
	busy,
	undoable,
	redoable,
	turnLeft,
	turnRight,
	setStraighten,
	setBrightnessSlider,
	setContrastSlider,
	setSaturationSlider,
	toggleAutoExposure,
	toggleAutoColor,
	toggleWhiteBalance,
	setCrop,
	reset,
	undo,
	redo,
} = editor;

onMounted(() => {
	// `load` atrapa sus propios errores (nunca rechaza); se descarta la promesa a
	// propósito. Hasta que termina, `busy` deshabilita los controles.
	void editor.load(props.path);
});

// ─── Medición del escenario y de la imagen ──────────────────────────────────────

const stageRef = ref<HTMLElement | null>(null);
const stageSize = ref({ width: 0, height: 0 });
const naturalSize = ref({ width: 0, height: 0 });

let observer: ResizeObserver | null = null;

onMounted(() => {
	if (stageRef.value) {
		observer = new ResizeObserver((entries) => {
			const rect = entries[0]?.contentRect;
			if (rect) stageSize.value = { width: rect.width, height: rect.height };
		});
		observer.observe(stageRef.value);
		stageSize.value = {
			width: stageRef.value.clientWidth,
			height: stageRef.value.clientHeight,
		};
	}
});

onBeforeUnmount(() => {
	observer?.disconnect();
	observer = null;
});

function onImageLoad(event: Event) {
	const img = event.target as HTMLImageElement;
	naturalSize.value = { width: img.naturalWidth, height: img.naturalHeight };
}

/** La proporción (ancho/alto) de la imagen ya con la rotación de 90° aplicada. */
const rotatedAspect = computed(() => {
	const { width, height } = naturalSize.value;
	if (width <= 0 || height <= 0) return 1;
	const quarter = current.value.rotation === 90 || current.value.rotation === 270;
	return quarter ? height / width : width / height;
});

/** El rectángulo (en px del escenario) donde entra la imagen ya rotada. */
const fitRect = computed<PixelRect>(() =>
	containedRect(stageSize.value.width, stageSize.value.height, rotatedAspect.value)
);

/** El estilo del contenedor de la imagen: el rectángulo donde entra, ya rotada. */
const wrapperStyle = computed(() => ({
	left: `${fitRect.value.x}px`,
	top: `${fitRect.value.y}px`,
	width: `${fitRect.value.width}px`,
	height: `${fitRect.value.height}px`,
}));

/**
 * El estilo de la `<img>`: se la dimensiona (intercambiando lados para 90°/270°) y
 * se la rota sobre el centro con la rotación de 90° más el enderezado fino; el
 * filtro de color reproduce los ajustes. Así llena el contenedor con la proporción
 * correcta.
 */
const imageStyle = computed(() => {
	const quarter = current.value.rotation === 90 || current.value.rotation === 270;
	const boxW = quarter ? fitRect.value.height : fitRect.value.width;
	const boxH = quarter ? fitRect.value.width : fitRect.value.height;
	const deg = current.value.rotation + current.value.straighten;
	return {
		width: `${boxW}px`,
		height: `${boxH}px`,
		transform: `translate(-50%, -50%) rotate(${deg}deg)`,
		filter: cssFilter(current.value),
	};
});

// ─── Recorte interactivo ─────────────────────────────────────────────────────────

/** El recorte que se dibuja: el borrador en curso, o el guardado, o todo el cuadro. */
const draftCrop = ref<CropRect | null>(null);
const activeCrop = computed<CropRect>(
	() => draftCrop.value ?? current.value.crop ?? { ...CROP_FULL }
);

/** El recorte como porcentajes, para posicionar el marco sobre el escenario. */
const cropBoxStyle = computed(() => {
	const c = activeCrop.value;
	return {
		left: `${c.left * 100}%`,
		top: `${c.top * 100}%`,
		width: `${(c.right - c.left) * 100}%`,
		height: `${(c.bottom - c.top) * 100}%`,
	};
});

const handles: CropHandle[] = ['nw', 'n', 'ne', 'e', 'se', 's', 'sw', 'w'];

/** Clase de posición de cada asa sobre el borde del marco de recorte. */
const handlePosition: Record<string, string> = {
	nw: 'left-0 top-0 -translate-x-1/2 -translate-y-1/2 cursor-nwse-resize',
	n: 'left-1/2 top-0 -translate-x-1/2 -translate-y-1/2 cursor-ns-resize',
	ne: 'right-0 top-0 translate-x-1/2 -translate-y-1/2 cursor-nesw-resize',
	e: 'right-0 top-1/2 translate-x-1/2 -translate-y-1/2 cursor-ew-resize',
	se: 'right-0 bottom-0 translate-x-1/2 translate-y-1/2 cursor-nwse-resize',
	s: 'left-1/2 bottom-0 -translate-x-1/2 translate-y-1/2 cursor-ns-resize',
	sw: 'left-0 bottom-0 -translate-x-1/2 translate-y-1/2 cursor-nesw-resize',
	w: 'left-0 top-1/2 -translate-x-1/2 -translate-y-1/2 cursor-ew-resize',
};

let dragHandle: CropHandle | null = null;
let startCrop: CropRect = { ...CROP_FULL };
let startFraction = { fx: 0, fy: 0 };
let startCenter = { cx: 0.5, cy: 0.5 };

/** La fracción (0..1) dentro del rectángulo de la imagen para un evento de puntero. */
function fractionFromEvent(event: PointerEvent): { fx: number; fy: number } {
	const stage = stageRef.value?.getBoundingClientRect();
	if (!stage) return { fx: 0, fy: 0 };
	const px = event.clientX - stage.left;
	const py = event.clientY - stage.top;
	return pointToFraction(px, py, fitRect.value);
}

function onHandleDown(event: PointerEvent, handle: CropHandle) {
	// Mientras carga o guarda no se acepta recortar: el cambio se descartaría.
	if (busy.value) return;
	event.preventDefault();
	event.stopPropagation();
	dragHandle = handle;
	startCrop = activeCrop.value;
	startFraction = fractionFromEvent(event);
	startCenter = {
		cx: (startCrop.left + startCrop.right) / 2,
		cy: (startCrop.top + startCrop.bottom) / 2,
	};
	draftCrop.value = startCrop;
	(event.target as HTMLElement).setPointerCapture?.(event.pointerId);
}

function onPointerMove(event: PointerEvent) {
	if (!dragHandle) return;
	const { fx, fy } = fractionFromEvent(event);
	if (dragHandle === 'move') {
		const cx = startCenter.cx + (fx - startFraction.fx);
		const cy = startCenter.cy + (fy - startFraction.fy);
		draftCrop.value = resizeCropByHandle(startCrop, 'move', cx, cy);
	} else {
		draftCrop.value = resizeCropByHandle(startCrop, dragHandle, fx, fy);
	}
}

function onPointerUp() {
	if (!dragHandle) return;
	if (draftCrop.value) setCrop(draftCrop.value);
	draftCrop.value = null;
	dragHandle = null;
}

// ─── Proporciones de recorte ─────────────────────────────────────────────────────

interface AspectOption {
	value: string;
	label: string;
	ratio: number | null;
}

const aspectOptions = computed<AspectOption[]>(() => [
	{ value: 'free', label: t('components.editor.aspectFree'), ratio: null },
	{ value: '1:1', label: '1:1', ratio: 1 },
	{ value: '4:3', label: '4:3', ratio: 4 / 3 },
	{ value: '3:2', label: '3:2', ratio: 3 / 2 },
	{ value: '16:9', label: '16:9', ratio: 16 / 9 },
]);

const aspect = ref('free');

function onAspect(value: string | null) {
	if (!value) return;
	aspect.value = value;
	const option = aspectOptions.value.find((o) => o.value === value);
	if (option?.ratio == null) return;
	setCrop(centeredCropForAspect(option.ratio, rotatedAspect.value));
}

// ─── Deslizadores de color ───────────────────────────────────────────────────────

const brightnessSlider = computed(() => factorToSlider(current.value.brightness));
const contrastSlider = computed(() => factorToSlider(current.value.contrast));
const saturationSlider = computed(() => factorToSlider(current.value.saturation));

// ─── Guardar / cancelar ──────────────────────────────────────────────────────────

async function onSave() {
	const ok = await editor.save(props.path);
	if (ok) emit('saved');
}
</script>

<template>
  <div class="absolute inset-0 z-20 flex flex-col bg-ui-bg" @pointermove="onPointerMove" @pointerup="onPointerUp">
    <!-- ── Barra superior: deshacer/rehacer, volver al original, cancelar, guardar ── -->
    <div class="flex shrink-0 items-center gap-2 border-b border-ui-line px-4 py-2">
      <span class="mr-auto text-sm font-medium text-tx-main">{{ t('components.editor.title') }}</span>

      <ActionButton
        icon="edit-undo"
        label=""
        :icon-alt="t('components.editor.undo')"
        :disabled="!undoable || busy"
        @click="undo"
      />
      <ActionButton
        icon="edit-redo"
        label=""
        :icon-alt="t('components.editor.redo')"
        :disabled="!redoable || busy"
        @click="redo"
      />
      <ActionButton
        icon="edit-clear-all"
        label=""
        :icon-alt="t('components.editor.reset')"
        :disabled="!hasEdits || busy"
        @click="reset"
      />

      <span class="mx-1 h-6 w-px bg-ui-line" aria-hidden="true" />

      <ActionButton
        icon="window-close"
        label=""
        :icon-alt="t('components.editor.cancel')"
        @click="emit('close')"
      />
      <ActionButton
        variant="primary"
        icon="document-save"
        :label="t('components.editor.save')"
        :disabled="busy || !isDirty"
        @click="onSave"
      />
    </div>

    <!-- ── Escenario de la imagen con el marco de recorte ── -->
    <div ref="stageRef" class="relative min-h-0 flex-1 overflow-hidden">
      <!-- La imagen, rotada y filtrada -->
      <div class="pointer-events-none absolute" :style="wrapperStyle">
        <img
          :src="props.imageSrc"
          alt=""
          draggable="false"
          class="absolute left-1/2 top-1/2 max-w-none select-none"
          :style="imageStyle"
          @load="onImageLoad"
        />
      </div>

      <!-- El marco de recorte, alineado a los ejes sobre la imagen -->
      <div class="absolute overflow-hidden" :style="wrapperStyle">
        <div
          class="absolute cursor-move rounded-corner-s shadow-[0_0_0_9999px_var(--color-ui-scrim)] ring-2 ring-ui-focus"
          :style="cropBoxStyle"
          @pointerdown="onHandleDown($event, 'move')"
        >
          <!-- Líneas guía (regla de los tercios) -->
          <div class="pointer-events-none absolute inset-0">
            <div class="absolute left-1/3 top-0 h-full w-px bg-ui-line" />
            <div class="absolute left-2/3 top-0 h-full w-px bg-ui-line" />
            <div class="absolute left-0 top-1/3 h-px w-full bg-ui-line" />
            <div class="absolute left-0 top-2/3 h-px w-full bg-ui-line" />
          </div>
          <!-- Asas -->
          <span
            v-for="handle in handles"
            :key="handle"
            class="absolute h-3 w-3 rounded-corner-full border border-ui-line bg-primary"
            :class="handlePosition[handle]"
            @pointerdown="onHandleDown($event, handle)"
          />
        </div>
      </div>
    </div>

    <!-- ── Controles ── -->
    <div class="flex shrink-0 flex-col gap-3 border-t border-ui-line px-4 py-3">
      <!-- Rotación y enderezado -->
      <div class="flex flex-wrap items-center gap-3">
        <div class="flex items-center gap-1">
          <ActionButton
            icon="image-rotate-left"
            label=""
            :icon-alt="t('components.editor.rotateLeft')"
            :disabled="busy"
            @click="turnLeft"
          />
          <ActionButton
            icon="image-rotate-right"
            label=""
            :icon-alt="t('components.editor.rotateRight')"
            :disabled="busy"
            @click="turnRight"
          />
        </div>
        <div class="flex min-w-48 flex-1 items-center gap-2 text-sm text-tx-muted">
          <span class="shrink-0">{{ t('components.editor.straighten') }}</span>
          <Slider
            class="flex-1"
            :model-value="current.straighten"
            :min="-45"
            :max="45"
            :step="0.5"
            :label="t('components.editor.straighten')"
            :value-text="`${current.straighten}°`"
            :disabled="busy"
            @update:model-value="setStraighten"
          />
          <span class="w-12 shrink-0 text-right tabular-nums text-tx-main">{{ current.straighten }}°</span>
        </div>
      </div>

      <!-- Proporción del recorte -->
      <div class="flex flex-wrap items-center gap-2">
        <span class="text-sm text-tx-muted">{{ t('components.editor.crop') }}</span>
        <SegmentedControl
          :model-value="aspect"
          :options="aspectOptions"
          :label="t('components.editor.crop')"
          :disabled="busy"
          @update:model-value="onAspect"
        />
      </div>

      <!-- Ajustes automáticos: se calculan en el backend y se ven al guardar -->
      <div class="flex flex-wrap items-center gap-2">
        <span class="text-sm text-tx-muted">{{ t('components.editor.auto') }}</span>
        <ActionButton
          variant="secondary"
          :label="t('components.editor.autoExposure')"
          :pressed="current.autoExposure"
          :title="t('components.editor.autoHint')"
          :disabled="busy"
          @click="toggleAutoExposure"
        />
        <ActionButton
          variant="secondary"
          :label="t('components.editor.autoColor')"
          :pressed="current.autoColor"
          :title="t('components.editor.autoHint')"
          :disabled="busy"
          @click="toggleAutoColor"
        />
        <ActionButton
          variant="secondary"
          :label="t('components.editor.whiteBalance')"
          :pressed="current.whiteBalance"
          :title="t('components.editor.autoHint')"
          :disabled="busy"
          @click="toggleWhiteBalance"
        />
      </div>

      <!-- Ajustes de color -->
      <div class="flex flex-col gap-3">
        <div class="flex items-center gap-2 text-sm text-tx-muted">
          <span class="w-20 shrink-0">{{ t('components.editor.brightness') }}</span>
          <Slider
            class="flex-1"
            :model-value="brightnessSlider"
            :min="-100"
            :max="100"
            :step="1"
            :label="t('components.editor.brightness')"
            :value-text="String(brightnessSlider)"
            :disabled="busy"
            @update:model-value="setBrightnessSlider"
          />
        </div>
        <div class="flex items-center gap-2 text-sm text-tx-muted">
          <span class="w-20 shrink-0">{{ t('components.editor.contrast') }}</span>
          <Slider
            class="flex-1"
            :model-value="contrastSlider"
            :min="-100"
            :max="100"
            :step="1"
            :label="t('components.editor.contrast')"
            :value-text="String(contrastSlider)"
            :disabled="busy"
            @update:model-value="setContrastSlider"
          />
        </div>
        <div class="flex items-center gap-2 text-sm text-tx-muted">
          <span class="w-20 shrink-0">{{ t('components.editor.saturation') }}</span>
          <Slider
            class="flex-1"
            :model-value="saturationSlider"
            :min="-100"
            :max="100"
            :step="1"
            :label="t('components.editor.saturation')"
            :value-text="String(saturationSlider)"
            :disabled="busy"
            @update:model-value="setSaturationSlider"
          />
        </div>
      </div>
    </div>
  </div>
</template>
