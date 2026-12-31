<script setup lang="ts">
/** biome-ignore-all lint/style/useVueMultiWordComponentNames: ver Lightbox.vue. */
/**
 * La presentación a pantalla completa (slideshow): recorre una secuencia de
 * imágenes sola o a mano, con fundido entre una y otra.
 *
 * **Es un diálogo** y lo dibuja la librería, igual que el visor: el foco entra
 * al abrir, Escape lo cierra (lo atiende `DialogContent`) y al cerrarse vuelve a
 * donde estaba. `size="full"` es para que el diálogo **sea** la pantalla.
 *
 * Toda la lógica —el reloj del avance automático, el avance manual y sus
 * límites— vive en `useSlideshow`; acá sólo se dibuja lo que decide y se cablean
 * las teclas. La secuencia la arma la vista (desde el álbum, la carpeta o lo
 * seleccionado) y llega ya lista por `items`.
 */
import { convertFileSrc } from '@tauri-apps/api/core';
import { useI18n } from '@vasakgroup/tauri-plugin-i18n';
import { ActionButton, Badge, Dialog, DialogContent, NumberField } from '@vasakgroup/vue-libvasak';
import { computed, onMounted, onUnmounted, watch } from 'vue';
import {
	MAX_SLIDESHOW_INTERVAL_MS,
	MIN_SLIDESHOW_INTERVAL_MS,
	useSlideshow,
} from '@/composables/useSlideshow';
import { fullViewPath } from '@/tools/image-formats';
import type { MediaItem } from '@/types/gallery';

const props = withDefaults(
	defineProps<{
		isOpen: boolean;
		items: MediaItem[];
		/** Desde qué imagen de la secuencia arrancar (por omisión, la primera). */
		startIndex?: number;
		/** Si arranca reproduciéndose sola (por omisión, sí). */
		autoplay?: boolean;
	}>(),
	{ startIndex: 0, autoplay: true }
);

const emit = defineEmits<{ close: [] }>();

const { t } = useI18n();

const show = useSlideshow({ items: () => props.items });

// ─── Fuente de la imagen ───────────────────────────────────────────────────────
// La misma que el visor: el original, salvo los formatos que WebKit no dibuja,
// que caen a la miniatura ya decodificada (decisión 2).
const currentSrc = computed(() =>
	show.current.value ? convertFileSrc(fullViewPath(show.current.value)) : ''
);
const currentName = computed(() => show.current.value?.original_path.split('/').pop() ?? '');

// ─── Intervalo configurable, en segundos para el campo ─────────────────────────
const intervalSeconds = computed<number>({
	get: () => Math.round(show.intervalMs.value / 1000),
	set: (value) => show.setIntervalMs((Number(value) || 0) * 1000),
});
const MIN_SECONDS = Math.round(MIN_SLIDESHOW_INTERVAL_MS / 1000);
const MAX_SECONDS = Math.round(MAX_SLIDESHOW_INTERVAL_MS / 1000);

// ─── Apertura y cierre ─────────────────────────────────────────────────────────
// Al abrir: arranca desde la imagen pedida y reproduce (o no) según `autoplay`.
// Al cerrar: corta el reloj para que no siga avanzando por detrás.
watch(
	() => props.isOpen,
	(open) => {
		if (open) {
			show.goTo(props.startIndex);
			if (props.autoplay) show.play();
			else show.pause();
		} else {
			show.stop();
		}
	},
	{ immediate: true }
);

// ─── Teclado ───────────────────────────────────────────────────────────────────
// Escape lo cierra `DialogContent`. Acá van las teclas de la presentación:
// flechas para ir a mano y espacio para pausar o reanudar.

/**
 * `true` si la tecla es de un control enfocado y no de la presentación: un campo
 * (el intervalo) o un botón (cerrar, siguiente, bucle…). Con el intervalo
 * enfocado las flechas mueven el cursor, y con un botón enfocado el espacio lo
 * activa; atender esas teclas acá les robaría su comportamiento nativo.
 */
function isControlTarget(target: EventTarget | null): boolean {
	if (!(target instanceof HTMLElement)) return false;
	const tag = target.tagName;
	return (
		tag === 'INPUT' ||
		tag === 'TEXTAREA' ||
		tag === 'SELECT' ||
		target.isContentEditable ||
		target.closest('button') !== null
	);
}

function handleKeydown(e: KeyboardEvent) {
	if (!props.isOpen) return;
	// Si otro control ya atendió la tecla, o el foco está en un campo o un botón,
	// la tecla es de él: no se navega ni se pausa por encima.
	if (e.defaultPrevented || isControlTarget(e.target)) return;
	switch (e.key) {
		case 'ArrowLeft':
			e.preventDefault();
			show.prev();
			break;
		case 'ArrowRight':
			e.preventDefault();
			show.next();
			break;
		case ' ':
			e.preventDefault();
			show.toggle();
			break;
	}
}

onMounted(() => window.addEventListener('keydown', handleKeydown));
onUnmounted(() => {
	window.removeEventListener('keydown', handleKeydown);
	show.stop();
});
</script>

<template>
  <Dialog :open="isOpen && show.length.value > 0" @update:open="emit('close')">
    <DialogContent size="full" :ariaLabel="t('components.slideshow.title')" class="bg-ui-bg">
      <!-- Se sale con Escape (lo atiende `DialogContent`) y con el botón de
           cerrar. A propósito NO se cierra al hacer clic en el fondo: en una
           presentación un clic perdido no debe cortarla. -->
      <div class="relative flex h-full w-full items-center justify-center overflow-hidden">
        <!-- ── La imagen, con fundido entre una y otra ──
             El fundido es de contenido (opacidad), 300 ms, el máximo de la forma
             Once UI; a quien pide menos movimiento se lo neutraliza el bloque
             global de `prefers-reduced-motion`. -->
        <Transition
          enter-active-class="transition-opacity duration-300 ease-ui-out"
          leave-active-class="transition-opacity duration-300 ease-ui-out"
          enter-from-class="opacity-0"
          leave-to-class="opacity-0"
        >
          <img
            v-if="show.current.value"
            :key="show.current.value.id"
            :src="currentSrc"
            :alt="currentName"
            class="absolute inset-0 m-auto max-h-full max-w-full object-contain"
            data-slide
          />
        </Transition>

        <!-- ── Cerrar ── -->
        <ActionButton
          class="absolute right-4 top-4 z-10"
          variant="overlay"
          custom-class="shadow-surface-s"
          icon="window-close"
          label=""
          :icon-alt="t('components.slideshow.close')"
          @click="emit('close')"
        />

        <!-- ── Contador ── -->
        <span v-if="show.length.value > 1" class="absolute left-4 top-4 z-10 flex" data-counter>
          <Badge variant="overlay" size="md" class="tabular-nums shadow-surface-s">
            {{ show.index.value + 1 }} / {{ show.length.value }}
          </Badge>
        </span>

        <!-- ── Anterior ── -->
        <ActionButton
          v-if="show.length.value > 1"
          class="absolute left-3 z-10"
          variant="overlay"
          custom-class="shadow-surface-s"
          size="lg"
          icon="go-previous"
          label=""
          :disabled="!show.loop.value && show.atStart.value"
          :icon-alt="t('components.slideshow.prev')"
          @click="show.prev()"
        />

        <!-- ── Siguiente ── -->
        <ActionButton
          v-if="show.length.value > 1"
          class="absolute right-3 z-10"
          variant="overlay"
          custom-class="shadow-surface-s"
          size="lg"
          icon="go-next"
          label=""
          :disabled="!show.loop.value && show.atEnd.value"
          :icon-alt="t('components.slideshow.next')"
          @click="show.next()"
        />

        <!-- ── Controles de abajo: reproducir/pausar, bucle e intervalo ── -->
        <div
          class="absolute inset-x-0 bottom-4 z-10 flex items-center justify-center gap-3"
          data-controls
        >
          <div
            class="flex items-center gap-3 rounded-corner-l border border-ui-line bg-ui-overlay px-3 py-2 shadow-surface-m"
          >
            <ActionButton
              variant="overlay"
              :icon="show.playing.value ? 'media-playback-pause' : 'media-playback-start'"
              label=""
              :icon-alt="show.playing.value ? t('components.slideshow.pause') : t('components.slideshow.play')"
              @click="show.toggle()"
            />
            <ActionButton
              variant="overlay"
              icon="media-playlist-repeat"
              label=""
              :pressed="show.loop.value"
              :icon-alt="t('components.slideshow.loop')"
              @click="show.loop.value = !show.loop.value"
            />
            <label class="flex items-center gap-2 text-label-m text-tx-main">
              <span>{{ t('components.slideshow.interval') }}</span>
              <NumberField
                v-model="intervalSeconds"
                class="w-16"
                :min="MIN_SECONDS"
                :max="MAX_SECONDS"
                :aria-label="t('components.slideshow.interval')"
              />
              <span class="text-tx-muted">{{ t('components.slideshow.seconds') }}</span>
            </label>
          </div>
        </div>
      </div>
    </DialogContent>
  </Dialog>
</template>
