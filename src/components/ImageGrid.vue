<script setup lang="ts">
import { invoke } from '@tauri-apps/api/core';
import { listen } from '@tauri-apps/api/event';
import { open as openFolderDialog } from '@tauri-apps/plugin-dialog';
import { useI18n } from '@vasakgroup/tauri-plugin-i18n';
import {
	ActionButton,
	AlertMessage,
	EmptyState,
	LoadingState,
	ProgressBar,
	SectionHeading,
} from '@vasakgroup/vue-libvasak';
import { computed, onMounted, onUnmounted, reactive, ref } from 'vue';
import MediaCard from '@/components/ui/MediaCard.vue';
import { cullingActionForKey, nextGridIndex, useCulling } from '@/composables/useCulling';
import { useGalleryContextMenu } from '@/composables/useGalleryContextMenu';
import { useMediaMetadata } from '@/composables/useMediaMetadata';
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
	/** Terminó una importación: copiados, salteados por ya estar indexados y errores. */
	'import-completed': [{ copied: number; skipped: number; errors: number }];
	/** La importación falló antes de copiar nada; trae el mensaje de error. */
	'import-failed': [string];
	'timeline-updated': [entries: TimelineEntry[]];
	/** Se puntuó una foto desde la grilla con el teclado y ya está guardada. */
	'metadata-updated': [item: MediaItem];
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
const { markOf, applyMark, unflag } = useCulling();
const { saveRating } = useMediaMetadata();

// ─── State ────────────────────────────────────────────────────────────────────

const images = ref<MediaItemWithLoading[]>([]);
const isLoading = ref(false);
const isScanning = ref(false);
// La importación reutiliza el estado ocupado del escaneo (el reindexado del
// final ES un escaneo), pero se marca aparte para mostrar su propio mensaje de
// avance y no abrir dos importaciones a la vez.
const isImporting = ref(false);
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

/**
 * Todos los ítems que la grilla muestra ahora, **en el orden en que se ven**,
 * para la presentación. Es `flatItems` (la grilla aplanada), no `images`: con el
 * orden «más viejas primero» la vista invierte los meses y cada mes, y la
 * presentación tiene que seguir ese mismo orden. También acierta para una
 * selección filtrada.
 */
function currentItems(): MediaItem[] {
	return flatItems.value;
}

/** Un clic en una tarjeta: en modo selección marca; si no, abre el visor. */
function onCardActivate(item: MediaItem) {
	// La tarjeta activada pasa a ser la enfocada, así el teclado sigue desde ella
	// (al cerrar el visor el foco vuelve a esta tarjeta).
	focusedId.value = item.id;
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

// ─── Navegación con teclado y culling ──────────────────────────────────────────
// La grilla se recorre con las flechas y se puntúa/marca sin tocar el ratón.
// El foco es real (sobre el `<button>` de la tarjeta): las teclas llegan acá por
// burbujeo desde la tarjeta enfocada, así que no hace falta un `tabindex` en la
// raíz ni un foco virtual aparte. `focusedId` sólo refleja cuál está enfocada,
// para dibujarle el anillo y saber sobre cuál actúa una tecla de culling.
const gridRoot = ref<HTMLElement | null>(null);
const focusedId = ref<number | null>(null);

/** El orden visual aplanado (meses en orden, fotos dentro de cada mes): sobre él navega el foco. */
const flatItems = computed(() => groupedByMonth.value.flatMap((group) => group.items));

function focusIndexOf(id: number | null): number {
	return id === null ? -1 : flatItems.value.findIndex((item) => item.id === id);
}

/**
 * Cuántas columnas tiene la grilla ahora. Se lee del `grid-template-columns`
 * resuelto —`auto-fill` lo deja en una lista de anchos, uno por columna—, que es
 * O(1) y exacto, en vez de medir cada tarjeta. Todas las secciones de mes
 * comparten ancho, así que alcanza con la primera. Sin grilla (vacía) es 1.
 */
function measureColumns(): number {
	const el = gridRoot.value?.querySelector<HTMLElement>('[data-media-grid]');
	if (!el) return 1;
	const template = getComputedStyle(el).gridTemplateColumns;
	const count = template.split(' ').filter((track) => track.trim() !== '').length;
	return Math.max(1, count);
}

/** Lleva el foco (real) a la tarjeta de `id` y la recuerda. */
function focusCard(id: number) {
	focusedId.value = id;
	gridRoot.value?.querySelector<HTMLElement>(`[data-media-id="${id}"]`)?.focus();
}

/**
 * Mueve el foco con una flecha. Le pasa a `nextGridIndex` el tamaño de cada mes
 * (en orden visual), no sólo el total: cada mes es su propia rejilla, y así
 * arriba/abajo respetan la columna al cruzar el borde entre dos meses.
 */
function moveFocus(key: string) {
	const items = flatItems.value;
	if (items.length === 0) return;
	const current = Math.max(0, focusIndexOf(focusedId.value));
	const monthCounts = groupedByMonth.value.map((group) => group.items.length);
	const next = nextGridIndex(current, key, measureColumns(), monthCounts);
	const target = items[next];
	if (target) focusCard(target.id);
}

/**
 * Fija el puntaje de la foto enfocada (0 lo quita) reusando el `set_rating` de
 * siempre. Además de reflejarlo en la grilla, avisa al padre (`metadata-updated`):
 * si el visor ya está abierto sobre esa foto, se mantiene al día por el mismo
 * camino que usa el puntaje del visor.
 */
async function rateItem(id: number, value: number) {
	const item = flatItems.value.find((entry) => entry.id === id);
	if (!item) return;
	const saved = await saveRating(item.original_path, value === 0 ? null : value);
	if (saved === undefined) return;
	const updated = { ...item, rating: saved };
	updateItem(updated);
	emit('metadata-updated', updated);
}

function isEditableTarget(target: EventTarget | null): boolean {
	if (!(target instanceof HTMLElement)) return false;
	return target.tagName === 'INPUT' || target.tagName === 'TEXTAREA' || target.isContentEditable;
}

/**
 * El teclado de la grilla: flechas y `Home`/`End` mueven el foco; `P`/`X`/`U`
 * marcan la foto enfocada y `0`–`5` la puntúan. `Enter`/`Espacio` los atiende el
 * `<button>` de la tarjeta de forma nativa (abre el visor o marca en modo
 * selección), así que no se tocan acá: hacerlo abriría dos veces. Con un
 * modificador puesto (atajos del sistema) o escribiendo en un campo, no se hace
 * nada.
 */
function onGridKeydown(e: KeyboardEvent) {
	if (e.ctrlKey || e.metaKey || e.altKey) return;
	if (isEditableTarget(e.target)) return;
	const items = flatItems.value;
	if (items.length === 0) return;
	// Un primer uso del teclado sin nada enfocado parte de la primera foto.
	if (focusIndexOf(focusedId.value) === -1) focusedId.value = items[0].id;

	switch (e.key) {
		case 'ArrowRight':
		case 'ArrowLeft':
		case 'ArrowUp':
		case 'ArrowDown':
		case 'Home':
		case 'End':
			e.preventDefault();
			moveFocus(e.key);
			return;
	}

	const action = cullingActionForKey(e.key);
	if (!action) return;
	const id = focusedId.value;
	const item = id === null ? undefined : items.find((entry) => entry.id === id);
	if (!item) return;
	e.preventDefault();
	switch (action.kind) {
		case 'pick':
			applyMark(item, 'pick');
			break;
		case 'reject':
			applyMark(item, 'reject');
			break;
		case 'unflag':
			unflag(item.id);
			break;
		case 'rate':
			void rateItem(item.id, action.value);
			break;
	}
}

/** El foco de una tarjeta se recuerda, para el anillo y para las teclas de culling. */
function onGridFocusin(e: FocusEvent) {
	const el = (e.target as HTMLElement | null)?.closest('[data-media-id]');
	const id = el?.getAttribute('data-media-id');
	if (id) focusedId.value = Number(id);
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
		// El foco se suelta si la foto enfocada ya no está a la vista: el anillo no
		// debe quedar apuntando a una foto que el filtro nuevo dejó afuera.
		if (focusedId.value !== null && !present.has(focusedId.value)) focusedId.value = null;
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

/**
 * Importa media desde una carpeta, una tarjeta o una cámara: abre el selector de
 * carpeta nativo y, si se elige un origen, dispara la importación en el backend.
 * El backend copia a una carpeta nueva de la biblioteca y reindexa lo copiado,
 * emitiendo los mismos `scan_progress` que un escaneo (de ahí que se muestre el
 * avance) y, al terminar, `import_completed` con el recuento (o `import_failed`).
 */
async function importMedia() {
	if (isScanning.value || isImporting.value) return;

	let source: string | null = null;
	try {
		const picked = await openFolderDialog({
			directory: true,
			multiple: false,
			title: t('components.imageGrid.importTitle'),
		});
		source = typeof picked === 'string' ? picked : null;
	} catch (err) {
		// Si el selector de carpeta falla, avisar en vez de quedarse en silencio.
		console.error('Import dialog error:', err);
		emit('import-failed', err instanceof Error ? err.message : String(err));
		return;
	}
	// Se canceló el diálogo: no se importa nada y no se toca el estado.
	if (!source) return;

	isImporting.value = true;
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
			await listen<{ destination: string; copied: number; skipped: number; errors: number }>(
				'import_completed',
				async (event) => {
					await loadImages();
					emit('scan-completed', { total: event.payload.copied, errors: event.payload.errors });
					emit('import-completed', {
						copied: event.payload.copied,
						skipped: event.payload.skipped,
						errors: event.payload.errors,
					});
					isScanning.value = false;
					isImporting.value = false;
					scanProgress.value = null;
					clearScanListeners();
				}
			)
		);
		scanUnlisteners.push(
			await listen<string>('import_failed', (event) => {
				emit('import-failed', event.payload);
				isScanning.value = false;
				isImporting.value = false;
				scanProgress.value = null;
				clearScanListeners();
			})
		);
		await invoke('import_media', { source });
	} catch (err) {
		// El comando rechazó antes de arrancar (p. ej. no se pudo resolver la
		// carpeta de la biblioteca): avisar, soltar los listeners que se hubieran
		// registrado y limpiar el estado.
		console.error('Import error:', err);
		emit('import-failed', err instanceof Error ? err.message : String(err));
		isScanning.value = false;
		isImporting.value = false;
		scanProgress.value = null;
		clearScanListeners();
	}
}

// ─── Labels ───────────────────────────────────────────────────────────────────

// El t() del plugin no interpola, así que los {0}/{1} se reemplazan a mano.
const scanningMessage = computed(() => {
	const progress = scanProgress.value;
	const idleKey = isImporting.value
		? 'components.imageGrid.importing'
		: 'components.imageGrid.scanning';
	if (!progress) return t(idleKey);
	const progressKey = isImporting.value
		? 'components.imageGrid.importingProgress'
		: 'components.imageGrid.scanningProgress';
	return t(progressKey)
		.replace('{0}', String(progress.processed))
		.replace('{1}', String(progress.total));
});

const itemCountLabel = computed(() =>
	t('components.imageGrid.itemCount').replace('{0}', String(images.value.length))
);

// El porcentaje para la banda de avance cuando ya hay fotos a la vista. `null`
// —indeterminado— mientras no llegó el primer `scan_progress` (el back avisa
// cada 10 archivos): la barra se muestra en movimiento sin un número falso.
const scanPercent = computed(() => {
	const progress = scanProgress.value;
	if (!progress || progress.total === 0) return null;
	return Math.round((progress.processed / progress.total) * 100);
});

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
	importMedia,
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
	currentItems,
});
</script>

<template>
  <div
    ref="gridRoot"
    class="@container block min-h-full"
    @contextmenu="handleContextMenu"
    @keydown="onGridKeydown"
    @focusin="onGridFocusin"
  >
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
      <!-- Avance no bloqueante: el estado de carga a pantalla completa es sólo
           para la galería vacía; con fotos a la vista, el escaneo y la
           importación muestran su progreso en una banda pegada arriba sin tapar
           la grilla (si no, una importación sobre una biblioteca ya poblada no
           daría ninguna señal). -->
      <div
        v-if="isScanning"
        class="sticky top-0 z-10 p-2 @min-[40rem]:p-3"
        data-scan-progress
      >
        <ProgressBar :value="scanPercent" :label="scanningMessage" show-value />
      </div>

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
        <div data-media-grid class="grid gap-2 p-2 @min-[40rem]:p-3" style="grid-template-columns: repeat(auto-fill, minmax(180px, 1fr))">
          <MediaCard
            v-for="item in group.items"
            :key="item.id"
            :item="item"
            :selectable="selectionMode"
            :selected="selectedIds.has(item.id)"
            :focused="item.id === focusedId"
            :mark="markOf(item.id)"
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
