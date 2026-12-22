<script setup lang="ts">
import { invoke } from '@tauri-apps/api/core';
import { listen } from '@tauri-apps/api/event';
import { useI18n } from '@vasakgroup/tauri-plugin-i18n';
import {
	ActionButton,
	AlertMessage,
	EmptyState,
	LoadingState,
	SectionHeading,
} from '@vasakgroup/vue-libvasak';
import { computed, onMounted, onUnmounted, reactive, ref } from 'vue';
import MediaCard from '@/components/ui/MediaCard.vue';
import { useGalleryContextMenu } from '@/composables/useGalleryContextMenu';
import { useMonthLabels } from '@/composables/useMonthLabels';
import type {
	FilterType,
	MediaItem,
	MediaItemWithLoading,
	SortOrder,
	TimelineEntry,
} from '@/types/gallery';

// ─── Emits & Props ────────────────────────────────────────────────────────────

const emit = defineEmits<{
	'image-clicked': [{ item: MediaItem; items: MediaItem[] }];
	'scan-started': [];
	'scan-completed': [{ total: number; errors: number }];
	'timeline-updated': [entries: TimelineEntry[]];
}>();

const props = withDefaults(
	defineProps<{
		autoScan?: boolean;
	}>(),
	{
		autoScan: true,
	}
);

const { t } = useI18n();
const { monthLong } = useMonthLabels();

// ─── State ────────────────────────────────────────────────────────────────────

const images = ref<MediaItemWithLoading[]>([]);
const isLoading = ref(false);
const isScanning = ref(false);
const error = ref<string | null>(null);
const mediaType = ref<FilterType>('all');
const sortOrder = ref<SortOrder>('newest');
// Lo que la barra de búsqueda filtra sobre el índice. El backend resuelve todo
// en una consulta (`search_media`); acá sólo se junta lo elegido.
const searchQuery = ref('');
const folder = ref('');
const dateFrom = ref('');
const dateTo = ref('');
/** La etiqueta jerárquica activa; trae también sus descendientes. Vacío no filtra. */
const tag = ref('');

/** Hay algún filtro puesto: la grilla vacía es «no hay coincidencias», no «no hay nada». */
const hasActiveFilter = computed(
	() =>
		Boolean(
			searchQuery.value.trim() || folder.value || dateFrom.value || dateTo.value || tag.value
		) || mediaType.value !== 'all'
);
const scanProgress = ref<{ processed: number; total: number } | null>(null);
let scanUnlisteners: Array<() => void> = [];

// ─── Selección múltiple ───────────────────────────────────────────────────────
// En modo selección, un clic sobre una foto la marca o la desmarca en vez de
// abrir el visor: es lo que alimenta «agregar al álbum» desde la galería. El
// conjunto es reactivo (Vue 3 observa los Set), así la tarjeta se repinta al
// marcarla. La selección guarda ids y se poda a lo que la grilla muestra tras
// cada carga: un filtro nuevo no deja marcada una foto que ya no está a la vista.
const selectionMode = ref(false);
const selectedIds = reactive(new Set<number>());
const selectionCount = computed(() => selectedIds.size);

function enterSelection() {
	selectionMode.value = true;
}

function exitSelection() {
	selectionMode.value = false;
	selectedIds.clear();
}

function clearSelection() {
	selectedIds.clear();
}

function toggleSelection(id: number) {
	if (selectedIds.has(id)) selectedIds.delete(id);
	else selectedIds.add(id);
}

/** Los ítems marcados que la grilla muestra ahora, para la acción en lote. */
function selectedItems(): MediaItem[] {
	return images.value.filter((item) => selectedIds.has(item.id));
}

/** Un clic en una tarjeta: en modo selección marca; si no, abre el visor. */
function onCardActivate(item: MediaItem) {
	if (selectionMode.value) toggleSelection(item.id);
	else emit('image-clicked', { item, items: images.value });
}

function clearScanListeners() {
	scanUnlisteners.forEach((u) => {
		u();
	});
	scanUnlisteners = [];
}

// ─── Month grouping ───────────────────────────────────────────────────────────

interface MonthGroup {
	key: string;
	label: string;
	items: MediaItemWithLoading[];
}

const groupedByMonth = computed<MonthGroup[]>(() => {
	const map = new Map<string, MonthGroup>();
	for (const item of images.value) {
		const d = new Date(item.created_at);
		const key = `${d.getFullYear()}-${String(d.getMonth() + 1).padStart(2, '0')}`;
		if (!map.has(key)) {
			map.set(key, { key, label: `${monthLong(d.getMonth() + 1)} ${d.getFullYear()}`, items: [] });
		}
		map.get(key)?.items.push(item);
	}

	// La base entrega lo más nuevo primero; para ver primero lo más viejo se da
	// vuelta tanto el orden de los meses como el de las fotos de cada mes.
	const groups = Array.from(map.values()).sort((a, b) =>
		sortOrder.value === 'newest' ? b.key.localeCompare(a.key) : a.key.localeCompare(b.key)
	);

	if (sortOrder.value === 'oldest') {
		return groups.map((group) => ({ ...group, items: [...group.items].reverse() }));
	}

	return groups;
});

function emitTimeline() {
	emit(
		'timeline-updated',
		groupedByMonth.value.map((g) => {
			const [year, month] = g.key.split('-').map(Number);
			return { key: g.key, year, month, count: g.items.length };
		})
	);
}

// ─── Data ─────────────────────────────────────────────────────────────────────

// Las búsquedas ahora se pisan (el campo rebota, las fechas cambian): si la
// respuesta de una vieja llega después de empezar otra, se descarta, para que
// no pise la grilla ni deje un error de una búsqueda que ya no corre.
let latestLoadId = 0;

async function loadImages() {
	const loadId = ++latestLoadId;
	isLoading.value = true;
	error.value = null;
	try {
		const result = await invoke<MediaItem[]>('search_media', {
			filter: {
				query: searchQuery.value || null,
				mediaType: mediaType.value === 'all' ? null : mediaType.value,
				folder: folder.value || null,
				dateFrom: dateFrom.value || null,
				dateTo: dateTo.value || null,
				tags: tag.value || null,
			},
		});
		if (loadId !== latestLoadId) return;
		images.value = result.map((i) => ({ ...i, isLoaded: false, isError: false }));
		// La selección se poda a lo que quedó a la vista: una foto que el filtro
		// nuevo deja afuera no sigue marcada en un lote que ya no la muestra.
		const present = new Set(result.map((i) => i.id));
		for (const id of [...selectedIds]) if (!present.has(id)) selectedIds.delete(id);
		emitTimeline();
	} catch (err) {
		if (loadId !== latestLoadId) return;
		error.value = err instanceof Error ? err.message : t('components.imageGrid.loadError');
		// Una carga que falló no deja resultados de la consulta anterior: si no se
		// vacían, `currentPaths()` seguiría devolviendo las rutas de la carpeta vieja
		// y una acción en lote caería sobre ellas aunque ya se eligió otra. Se limpia
		// también la selección: si no, la barra seguiría ofreciendo «agregar al
		// álbum» con un conteo que ya no corresponde a ninguna foto a la vista.
		images.value = [];
		selectedIds.clear();
		emitTimeline();
	} finally {
		if (loadId === latestLoadId) isLoading.value = false;
	}
}

async function scanMedia() {
	if (isScanning.value) return;
	isScanning.value = true;
	scanProgress.value = null;
	emit('scan-started');
	clearScanListeners();

	try {
		scanUnlisteners.push(
			await listen<{ total_found: number; processed: number; errors: number }>(
				'scan_progress',
				(event) => {
					scanProgress.value = {
						processed: event.payload.processed,
						total: event.payload.total_found,
					};
				}
			)
		);
		scanUnlisteners.push(
			await listen<{ total_found: number; processed: number; errors: number }>(
				'scan_completed',
				async (event) => {
					await loadImages();
					emit('scan-completed', { total: event.payload.processed, errors: event.payload.errors });
					isScanning.value = false;
					scanProgress.value = null;
					clearScanListeners();
				}
			)
		);
		await invoke('scan_media');
	} catch (err) {
		console.error('Scan error:', err);
		isScanning.value = false;
	}
}

// ─── Labels ───────────────────────────────────────────────────────────────────

// El t() del plugin no interpola, así que los {0}/{1} se reemplazan a mano.
const scanningMessage = computed(() => {
	const progress = scanProgress.value;
	if (!progress) return t('components.imageGrid.scanning');
	return t('components.imageGrid.scanningProgress')
		.replace('{0}', String(progress.processed))
		.replace('{1}', String(progress.total));
});

const itemCountLabel = computed(() =>
	t('components.imageGrid.itemCount').replace('{0}', String(images.value.length))
);

// ─── Actions ──────────────────────────────────────────────────────────────────

function filterByType(type: string) {
	mediaType.value = type as FilterType;
	void loadImages();
}

/** La barra de búsqueda ya rebota las teclas; acá se consulta de una. */
function setSearch(query: string) {
	searchQuery.value = query;
	void loadImages();
}

function setFolder(value: string) {
	folder.value = value;
	void loadImages();
}

function setDateRange(from: string, to: string) {
	dateFrom.value = from;
	dateTo.value = to;
	void loadImages();
}

/** Fija la etiqueta jerárquica activa (vacío la quita) y reconsulta la grilla. */
function setTag(value: string) {
	tag.value = value;
	void loadImages();
}

function sortBy(order: SortOrder) {
	sortOrder.value = order;
	emitTimeline();
}

function scrollToMonth(key: string) {
	document.getElementById(`month-${key}`)?.scrollIntoView({ behavior: 'smooth', block: 'start' });
}

onMounted(() => (props.autoScan ? scanMedia() : loadImages()));

onUnmounted(() => {
	clearScanListeners();
});

// ─── Menú contextual ─────────────────────────────────────────────────────────
// El clic derecho abre el menú del escritorio. Para saber sobre qué foto se hizo
// clic se busca la miniatura que contiene el punto donde cayó: así alcanza un
// solo menú para toda la grilla en lugar de uno por miniatura.

function openItem(item: MediaItem) {
	emit('image-clicked', { item, items: images.value });
}

const { showMenu } = useGalleryContextMenu({
	open: openItem,
	reload: () => loadImages(),
	scan: scanMedia,
	filter: filterByType,
	sort: sortBy,
	currentFilter: () => mediaType.value,
	currentSort: () => sortOrder.value,
});

function findContextItem(event: MouseEvent): MediaItem | null {
	const target = event.target as HTMLElement | null;
	const card = target?.closest('[data-media-id]');
	const id = card?.getAttribute('data-media-id');

	if (!id) {
		return null;
	}

	return images.value.find((item) => String(item.id) === id) ?? null;
}

function handleContextMenu(event: MouseEvent) {
	void showMenu(event, findContextItem(event));
}

/** Refleja en la grilla el puntaje o las etiquetas que se acaban de guardar. */
function updateItem(updated: MediaItem) {
	const index = images.value.findIndex((item) => item.id === updated.id);
	if (index !== -1) images.value[index] = { ...images.value[index], ...updated };
}

/** Las rutas de lo que la grilla muestra ahora, para una acción en lote. */
function currentPaths(): string[] {
	return images.value.map((item) => item.original_path);
}

defineExpose({
	updateItem,
	loadImages,
	scanMedia,
	filterByType,
	setSearch,
	setFolder,
	setDateRange,
	setTag,
	sortBy,
	scrollToMonth,
	currentPaths,
	isLoading,
	error,
	// Selección múltiple, para «agregar al álbum» desde la galería.
	selectionMode,
	selectionCount,
	enterSelection,
	exitSelection,
	clearSelection,
	toggleSelection,
	selectedItems,
});
</script>

<template>
  <div class="@container block min-h-full" @contextmenu="handleContextMenu">
    <!-- `@container`: el relleno de la grilla depende del ancho que le den a
         la galería, no del de la pantalla (en WebKitGTK `matchMedia` no
         avisa). El comentario va adentro: arriba de la raíz la volvería un
         fragmento. -->
    <LoadingState v-if="isLoading" :label="t('components.imageGrid.loading')" />

    <!-- El aviso pone el color y el rol; lo que lo centra en el hueco de la
         grilla es este contenedor, porque `AlertMessage` es el aviso que va
         dentro de una sección y no sabe nada de dónde lo pongan. -->
    <div v-else-if="error" class="flex min-h-64 flex-col items-center justify-center gap-4 p-8">
      <AlertMessage tone="error" icon="dialog-error">{{ error }}</AlertMessage>
      <ActionButton variant="secondary" :label="t('common.retry')" @click="loadImages()" />
    </div>

    <LoadingState v-else-if="isScanning && images.length === 0" :label="scanningMessage" />

    <EmptyState
      v-else-if="images.length === 0"
      :title="hasActiveFilter ? t('components.imageGrid.emptyFiltered') : t('components.imageGrid.empty')"
      icon="photo"
    >
      <!-- Con un filtro puesto no hay nada que escanear: lo que falta son
           coincidencias, no fotos indexadas. -->
      <ActionButton
        v-if="!isScanning && !hasActiveFilter"
        :label="t('components.imageGrid.scanNow')"
        @click="scanMedia"
      />
    </EmptyState>

    <template v-else>
      <section
        v-for="group in groupedByMonth"
        :key="group.key"
        :id="`month-${group.key}`"
        class="scroll-mt-2"
      >
        <!-- Cabecera del mes: pegada arriba y opaca, sin desenfoque (lo que
             pasa por debajo no se ve a través del fondo de la ventana). -->
        <SectionHeading
          class="rounded-corner-m px-3"
          as="h2"
          sticky
          divider
          :title="group.label"
          :count="group.items.length"
        />

        <!-- Grid -->
        <div class="grid gap-2 p-2 @min-[40rem]:p-3" style="grid-template-columns: repeat(auto-fill, minmax(180px, 1fr))">
          <MediaCard
            v-for="item in group.items"
            :key="item.id"
            :item="item"
            :selectable="selectionMode"
            :selected="selectedIds.has(item.id)"
            @click="onCardActivate"
          />
        </div>
      </section>

      <!-- Total count -->
      <p class="px-4 py-3 text-center text-xs text-tx-muted">
        {{ itemCountLabel }}
      </p>
    </template>
  </div>
</template>
