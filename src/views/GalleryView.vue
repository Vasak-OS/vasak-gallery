<script setup lang="ts">
import { invoke } from '@tauri-apps/api/core';
import { useI18n } from '@vasakgroup/tauri-plugin-i18n';
import {
	ActionButton,
	Checkbox,
	Chip,
	Dialog,
	DialogBody,
	DialogContent,
	DialogFooter,
	DialogHeader,
	DialogTitle,
	NumberField,
	PageHeader,
	SearchField,
	SelectField,
} from '@vasakgroup/vue-libvasak';
import { computed, onMounted, ref, watch } from 'vue';
import { useRoute, useRouter } from 'vue-router';
import ImageGrid from '@/components/ImageGrid.vue';
import Lightbox from '@/components/Lightbox.vue';
import TimelineSidebar from '@/components/TimelineSidebar.vue';
import { offsetToSeconds, useCaptureDate } from '@/composables/useCaptureDate';
import { useNotification } from '@/composables/useNotification';
import type { LightboxState, MediaItem, TimelineEntry } from '@/types/gallery';

const { t } = useI18n();
const router = useRouter();
const route = useRoute();
const { notify } = useNotification();

// ─── Filtro por etiqueta ─────────────────────────────────────────────────────
// La etiqueta activa viaja en la URL (`?tag=viaje|japón`): así el gestor de
// etiquetas abre la galería ya filtrada con un `router.push`, y el filtro
// sobrevive a recargar la vista. La grilla la resuelve inclusiva de
// descendientes; acá sólo se dibuja la pastilla para quitarla.
const activeTag = computed(() => {
	// Con interrogación: en la aplicación siempre hay ruta, pero un montaje de
	// prueba de la vista sin enrutador no la tiene, y no debe reventar por eso.
	const value = route?.query.tag;
	return typeof value === 'string' ? value : '';
});

function applyTag() {
	gridRef.value?.setTag(activeTag.value);
}

function clearTag() {
	// Sacar la etiqueta de la URL; el watch la saca de la grilla.
	const query = { ...route.query };
	delete query.tag;
	void router.push({ name: 'gallery', query });
}

const lightbox = ref<LightboxState>({ isOpen: false, currentItem: null, items: [] });
/** Mantiene en sync la grilla y el visor con el puntaje y las etiquetas guardados. */
function onMetadataUpdated(updated: MediaItem) {
	lightbox.value.items = lightbox.value.items.map((item) =>
		item.id === updated.id ? { ...item, ...updated } : item
	);
	// Un guardado tardío puede ser de una foto que ya no es la abierta.
	if (lightbox.value.currentItem?.id === updated.id) lightbox.value.currentItem = updated;
	// Con un filtro por etiqueta activo, editar las etiquetas cambia la membresía:
	// quitarle la última etiqueta que coincide saca la foto del filtro, y dejarla
	// en su lugar la mostraría de más, con el conteo de la línea de tiempo y
	// `currentPaths()` desfasados. Reconsultar reacomoda todo (igual que al
	// corregir la fecha); sin filtro de etiqueta alcanza con cambiar el ítem en su
	// lugar, que es más barato y no reordena la grilla por un puntaje.
	if (activeTag.value) {
		void gridRef.value?.loadImages();
	} else {
		gridRef.value?.updateItem(updated);
	}
}

/**
 * Tras corregir la fecha de una foto: se refleja en el visor abierto y se vuelve a
 * consultar la grilla. La fecha efectiva ordena, agrupa y filtra, así que la foto
 * puede cambiar de mes o salir del filtro activo; reconsultar reacomoda todo y
 * saca de `currentPaths()` lo que ya no corresponde (a diferencia del puntaje o
 * las etiquetas, que sólo cambian el ítem en su lugar).
 */
function onCaptureDateUpdated(updated: MediaItem) {
	lightbox.value.items = lightbox.value.items.map((item) =>
		item.id === updated.id ? { ...item, ...updated } : item
	);
	if (lightbox.value.currentItem?.id === updated.id) lightbox.value.currentItem = updated;
	void gridRef.value?.loadImages();
}

function openLightbox(payload: { item: MediaItem; items: MediaItem[] }) {
	lightbox.value = { isOpen: true, currentItem: payload.item, items: payload.items };
}

const timelineEntries = ref<TimelineEntry[]>([]);

/**
 * La línea de tiempo abierta encima de la grilla, en una ventana angosta.
 *
 * Por debajo de 30 rem de ancho la barra no entra al lado de la grilla sin
 * comerle la única columna de fotos, así que se esconde y se abre con el botón
 * de la cabecera, como en una aplicación de teléfono. En el ancho de siempre la
 * barra va al lado, igual que antes, y este estado no se usa.
 */
const timelineOpen = ref(false);
const activeTimelineKey = ref<string | null>(null);
const gridRef = ref();

// ─── Búsqueda ──────────────────────────────────────────────────────────────
// El texto y el rango de fechas los dibuja esta vista; la grilla los resuelve
// contra el índice (`ImageGrid.setSearch` / `setDateRange`). El campo rebota
// las teclas, así que `search` llega ya espaciado.
const searchText = ref('');
const dateFrom = ref('');
const dateTo = ref('');

function applyDates() {
	gridRef.value?.setDateRange(dateFrom.value, dateTo.value);
}

// ─── Carpeta de origen ───────────────────────────────────────────────────────
// Las carpetas que el índice conoce, para elegir una. Se leen al montar y se
// refrescan cuando un escaneo trae carpetas nuevas. El valor vacío es «todas».
const selectedFolder = ref('');
const folderOptions = ref<Array<{ label: string; value: string }>>([]);

async function loadFolders() {
	try {
		const folders = await invoke<string[]>('list_folders');
		folderOptions.value = [
			{ label: t('views.gallery.allFolders'), value: '' },
			// La ruta de la carpeta, sin la barra final, como etiqueta y como valor.
			...folders.map((dir) => ({ label: dir.replace(/\/$/, ''), value: dir })),
		];
	} catch {
		folderOptions.value = [{ label: t('views.gallery.allFolders'), value: '' }];
	}
}

function onFolderChange(value: string) {
	selectedFolder.value = value;
	gridRef.value?.setFolder(value);
}

onMounted(() => {
	void loadFolders();
	applyTag();
});

// El gestor de etiquetas navega acá cambiando `?tag=`; reflejarlo en la grilla.
watch(activeTag, applyTag);

function onTimelineUpdated(entries: TimelineEntry[]) {
	timelineEntries.value = entries;
	if (!activeTimelineKey.value) activeTimelineKey.value = entries[0]?.key ?? null;
}
function onTimelineJump(key: string) {
	activeTimelineKey.value = key;
	gridRef.value?.scrollToMonth(key);
	// Elegido el mes, la barra que tapaba la grilla ya cumplió.
	timelineOpen.value = false;
}

// ─── Desplazar fechas en lote ────────────────────────────────────────────────
// Corrige un desfase constante del reloj de la cámara sobre todo lo que la grilla
// muestra ahora: se aplica el mismo offset con signo a cada foto filtrada. Reusa
// los filtros de arriba —carpeta, fechas, tipo, búsqueda— como selección.

const { shiftCaptureDates } = useCaptureDate();
const shiftOpen = ref(false);
const shiftDays = ref(0);
const shiftHours = ref(0);
const shiftMinutes = ref(0);
const shiftSeconds = ref(0);
const shiftWriteXmp = ref(false);
const shifting = ref(false);
/**
 * Las rutas del lote, congeladas al abrir el diálogo. No se vuelven a leer al
 * aplicar: entre abrir y aplicar, cambiar de carpeta o de filtro reemplaza lo que
 * muestra la grilla, y el desplazamiento tiene que caer sobre lo que la persona
 * vio al confirmar, no sobre otra cosa.
 */
const shiftPaths = ref<string[]>([]);
/** Cuántas fotos abarca el lote: el tamaño de la instantánea. */
const shiftCount = computed(() => shiftPaths.value.length);

/** El offset total en segundos; cero no cambia nada y el backend lo rechaza. */
const shiftTotalSeconds = computed(() =>
	offsetToSeconds({
		days: shiftDays.value,
		hours: shiftHours.value,
		minutes: shiftMinutes.value,
		seconds: shiftSeconds.value,
	})
);

const canApplyShift = computed(() => shiftTotalSeconds.value !== 0 && shiftCount.value > 0);

function openShift() {
	// Con la grilla cargando o con una carga fallida, lo que muestra no es un
	// conjunto válido: no se abre, para no congelar rutas viejas ni ninguna.
	if (gridRef.value?.isLoading || gridRef.value?.error) return;
	shiftDays.value = 0;
	shiftHours.value = 0;
	shiftMinutes.value = 0;
	shiftSeconds.value = 0;
	shiftWriteXmp.value = false;
	shiftPaths.value = gridRef.value?.currentPaths() ?? [];
	shiftOpen.value = true;
}

async function applyShift() {
	const paths = shiftPaths.value;
	if (!paths.length || !canApplyShift.value || shifting.value) return;
	shifting.value = true;
	try {
		const report = await shiftCaptureDates(
			paths,
			{
				days: shiftDays.value,
				hours: shiftHours.value,
				minutes: shiftMinutes.value,
				seconds: shiftSeconds.value,
			},
			shiftWriteXmp.value
		);
		// `undefined` = falló el desplazamiento; el composable ya avisó.
		if (!report) return;
		shiftOpen.value = false;
		// Muchas fotos cambian de mes: recargar es más simple y correcto que
		// reacomodarlas a mano en la grilla.
		await gridRef.value?.loadImages();
		notify(t('views.gallery.shift.done').replace('{0}', String(report.updated)));
		if (report.xmp_errors.length > 0) {
			notify(
				t('views.gallery.shift.xmpErrors').replace('{0}', String(report.xmp_errors.length)),
				'error'
			);
		}
	} finally {
		shifting.value = false;
	}
}
</script>

<template>
  <div class="@container/window flex h-full w-full flex-col overflow-hidden">
    <!-- Ocupa todo el espacio que le da WindowAppLayout. Es el contenedor que
         decide si la línea de tiempo va al lado o se abre encima: el ancho de
         la ventana, no el de la pantalla. -->

    <!-- Header fijo. Los filtros siguen siendo acciones y no un selector con
         uno elegido: mostrar cuál está activo sería agregarle información a la
         pantalla (decisión 3 de vue-libvasak#74). -->
    <PageHeader
      class="shrink-0 px-4 py-3"
      size="lg"
      :eyebrow="t('views.gallery.section')"
      :title="t('views.gallery.title')">
      <template #actions>
        <ActionButton variant="secondary" icon="view-refresh" :label="t('views.gallery.scan')" @click="gridRef?.scanMedia()" />
        <ActionButton variant="secondary" icon="view-grid" :label="t('views.gallery.filterAll')" @click="gridRef?.filterByType('all')" />
        <ActionButton variant="secondary" icon="image-x-generic" :label="t('views.gallery.filterImages')" @click="gridRef?.filterByType('image')" />
        <ActionButton variant="secondary" icon="video-x-generic" :label="t('views.gallery.filterVideos')" @click="gridRef?.filterByType('video')" />
        <ActionButton variant="secondary" icon="document-open-recent" :label="t('views.gallery.shiftDates')" :disabled="Boolean(gridRef?.isLoading || gridRef?.error)" @click="openShift" />
        <ActionButton variant="secondary" icon="edit-copy" :label="t('views.gallery.duplicates')" @click="router.push({ name: 'duplicates' })" />
        <ActionButton variant="secondary" icon="mark-location" :label="t('views.gallery.map')" @click="router.push({ name: 'map' })" />
        <ActionButton variant="secondary" icon="tag" :label="t('views.gallery.tags')" @click="router.push({ name: 'tags' })" />
        <ActionButton
          class="@min-[30rem]/window:hidden"
          variant="secondary"
          icon="x-office-calendar"
          :label="t('views.gallery.timeline')"
          :pressed="timelineOpen"
          @click="timelineOpen = !timelineOpen"
        />
      </template>
    </PageHeader>

    <!-- Barra de búsqueda: nombre del archivo y rango de fechas, en vivo sobre
         la grilla. El tipo sigue en las acciones de la cabecera y se combina
         con esto. Va fija bajo la cabecera, así no se la lleva el scroll. -->
    <div class="flex shrink-0 flex-wrap items-center gap-2 px-4 pb-3">
      <SearchField
        class="min-w-0 flex-1 basis-48"
        :model-value="searchText"
        :placeholder="t('views.gallery.searchPlaceholder')"
        :label="t('views.gallery.searchLabel')"
        :debounce="250"
        :busy="Boolean(gridRef?.isLoading)"
        @update:model-value="searchText = $event"
        @search="gridRef?.setSearch($event)"
      />
      <SelectField
        class="min-w-0 basis-44 text-label-m"
        :model-value="selectedFolder"
        :options="folderOptions"
        :label="t('views.gallery.folderLabel')"
        @update:model-value="onFolderChange"
      />
      <div class="flex items-center gap-2 text-tx-muted">
        <label class="flex items-center gap-1 text-label-m">
          <span>{{ t('views.gallery.dateFrom') }}</span>
          <input
            v-model="dateFrom"
            type="date"
            class="rounded-corner-s border border-ui-line bg-ui-surface px-2 py-1 text-tx-main"
            :aria-label="t('views.gallery.dateFrom')"
            @change="applyDates"
          />
        </label>
        <label class="flex items-center gap-1 text-label-m">
          <span>{{ t('views.gallery.dateTo') }}</span>
          <input
            v-model="dateTo"
            type="date"
            class="rounded-corner-s border border-ui-line bg-ui-surface px-2 py-1 text-tx-main"
            :aria-label="t('views.gallery.dateTo')"
            @change="applyDates"
          />
        </label>
      </div>
      <!-- La etiqueta activa, para verla y quitarla. Al hacer clic se saca. -->
      <Chip
        v-if="activeTag"
        :label="activeTag"
        :caption="t('views.gallery.tagFilter')"
        icon="edit-clear"
        interactive
        :title="t('views.gallery.clearTagFilter')"
        @click="clearTag"
      />
    </div>

    <!-- Cuerpo: área scrolleable + sidebar derecho -->
    <div class="relative flex min-h-0 flex-1">
      <!-- Este es el único scroll container -->
      <main class="min-w-0 flex-1 overflow-y-auto">
        <ImageGrid
          ref="gridRef"
          :auto-scan="true"
          @image-clicked="openLightbox"
          @timeline-updated="onTimelineUpdated"
          @scan-completed="loadFolders"
        />
      </main>
      <!-- Al lado de la grilla, en el ancho de siempre. -->
      <div class="hidden min-h-0 @min-[30rem]/window:flex" data-timeline-docked>
        <TimelineSidebar
          :entries="timelineEntries"
          :active-key="activeTimelineKey"
          @jump="onTimelineJump"
        />
      </div>
      <!-- Encima de la grilla, en una ventana angosta y sólo si se pidió. -->
      <div
        v-if="timelineOpen"
        class="absolute inset-y-0 right-0 z-20 flex shadow-surface-l @min-[30rem]/window:hidden"
        data-timeline-overlay
      >
        <TimelineSidebar
          :entries="timelineEntries"
          :active-key="activeTimelineKey"
          always-expanded
          @jump="onTimelineJump"
        />
      </div>
    </div>

    <Lightbox
      :is-open="lightbox.isOpen"
      :current-item="lightbox.currentItem"
      :items="lightbox.items"
      @close="lightbox.isOpen = false"
      @navigate="lightbox.currentItem = $event"
      @metadata-updated="onMetadataUpdated"
      @capture-date-updated="onCaptureDateUpdated"
    />

    <!-- Desplazar fechas en lote: el mismo offset con signo sobre cada foto de la
         vista filtrada, para corregir un desfase del reloj de la cámara. -->
    <Dialog :open="shiftOpen" @update:open="shiftOpen = $event">
      <DialogContent size="md" :aria-label="t('views.gallery.shift.title')">
        <DialogHeader>
          <DialogTitle>{{ t('views.gallery.shift.title') }}</DialogTitle>
        </DialogHeader>
        <DialogBody>
          <p class="mb-3 text-body-m text-tx-muted">
            {{ t('views.gallery.shift.summary').replace('{0}', String(shiftCount)) }}
          </p>
          <!-- Cada número lleva su nombre accesible en el propio `NumberField`
               (`aria-label`); el texto de arriba es la leyenda visible. No se usa
               `<label>` porque no envuelve un control nativo, sólo el componente. -->
          <div class="flex flex-wrap items-end gap-2">
            <div class="flex flex-col gap-1 text-label-s text-tx-muted">
              <span>{{ t('views.gallery.shift.days') }}</span>
              <NumberField v-model="shiftDays" class="w-20" :aria-label="t('views.gallery.shift.days')" />
            </div>
            <div class="flex flex-col gap-1 text-label-s text-tx-muted">
              <span>{{ t('views.gallery.shift.hours') }}</span>
              <NumberField v-model="shiftHours" class="w-20" :aria-label="t('views.gallery.shift.hours')" />
            </div>
            <div class="flex flex-col gap-1 text-label-s text-tx-muted">
              <span>{{ t('views.gallery.shift.minutes') }}</span>
              <NumberField v-model="shiftMinutes" class="w-20" :aria-label="t('views.gallery.shift.minutes')" />
            </div>
            <div class="flex flex-col gap-1 text-label-s text-tx-muted">
              <span>{{ t('views.gallery.shift.seconds') }}</span>
              <NumberField v-model="shiftSeconds" class="w-20" :aria-label="t('views.gallery.shift.seconds')" />
            </div>
          </div>
          <p class="mt-2 text-label-s text-tx-muted">{{ t('views.gallery.shift.hint') }}</p>
          <Checkbox v-model="shiftWriteXmp" class="mt-3" :label="t('views.gallery.shift.writeXmp')" />
        </DialogBody>
        <DialogFooter>
          <ActionButton variant="ghost" :label="t('views.gallery.shift.cancel')" @click="shiftOpen = false" />
          <ActionButton
            variant="primary"
            :label="t('views.gallery.shift.apply')"
            :disabled="!canApplyShift || shifting"
            @click="applyShift"
          />
        </DialogFooter>
      </DialogContent>
    </Dialog>
  </div>
</template>
