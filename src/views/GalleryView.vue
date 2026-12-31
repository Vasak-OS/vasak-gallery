<script setup lang="ts">
import { invoke } from '@tauri-apps/api/core';
import { open as openFolderDialog } from '@tauri-apps/plugin-dialog';
import { useI18n } from '@vasakgroup/tauri-plugin-i18n';
import {
	ActionButton,
	AlertMessage,
	Checkbox,
	Chip,
	Dialog,
	DialogBody,
	DialogContent,
	DialogFooter,
	DialogHeader,
	DialogTitle,
	EmptyState,
	NumberField,
	PageHeader,
	SearchField,
	SelectField,
	TextInput,
	ThemeIcon,
} from '@vasakgroup/vue-libvasak';
import { computed, onMounted, onUnmounted, ref, useId, watch } from 'vue';
import { useRoute, useRouter } from 'vue-router';
import ImageGrid from '@/components/ImageGrid.vue';
import Lightbox from '@/components/Lightbox.vue';
import Slideshow from '@/components/Slideshow.vue';
import TimelineSidebar from '@/components/TimelineSidebar.vue';
import { normalizeAlbumName, useAlbums } from '@/composables/useAlbums';
import { offsetToSeconds, useCaptureDate } from '@/composables/useCaptureDate';
import { useCulling } from '@/composables/useCulling';
import { useNotification } from '@/composables/useNotification';
import { buildSlideshowSequence } from '@/composables/useSlideshow';
import {
	mergeSuggestions,
	type SearchSuggestion,
	tagSuggestions,
	typeSuggestions,
} from '@/tools/search-suggestions';
import type { Album, LightboxState, MediaItem, TimelineEntry } from '@/types/gallery';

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

// ─── Presentación (slideshow) ─────────────────────────────────────────────────
// La secuencia la arma `buildSlideshowSequence` desde la fuente de la vista: lo
// seleccionado si hay selección, o todo lo que se ve; sólo imágenes.
const slideshow = ref<{ isOpen: boolean; items: MediaItem[] }>({ isOpen: false, items: [] });

function startSlideshow() {
	// Si la grilla está cargando (o falló), `currentItems()` sería la carpeta o el
	// filtro anterior: no se captura esa secuencia vieja (igual que `openShift`).
	if (gridRef.value?.isLoading || gridRef.value?.error) return;
	const all = gridRef.value?.currentItems() ?? [];
	const ids = selecting.value ? currentSelectionIds() : undefined;
	const sequence = buildSlideshowSequence(all, ids);
	if (sequence.length === 0) {
		notify(t('views.gallery.slideshow.empty'), 'warning');
		return;
	}
	slideshow.value = { isOpen: true, items: sequence };
}

/** Compara dos listas de etiquetas por contenido y orden. */
function sameTags(a: string[] | undefined, b: string[] | undefined): boolean {
	const left = a ?? [];
	const right = b ?? [];
	return left.length === right.length && left.every((tag, index) => tag === right[index]);
}

/** Mantiene en sync la grilla y el visor con el puntaje, las etiquetas y la nota guardados. */
function onMetadataUpdated(updated: MediaItem) {
	// El valor previo, para saber si la descripción o las etiquetas cambiaron
	// (los metadatos de este camino que pueden cambiar la membresía de una
	// búsqueda de texto o de un filtro por etiqueta).
	const previous = lightbox.value.items.find((item) => item.id === updated.id);
	lightbox.value.items = lightbox.value.items.map((item) =>
		item.id === updated.id ? { ...item, ...updated } : item
	);
	// Un guardado tardío puede ser de una foto que ya no es la abierta.
	if (lightbox.value.currentItem?.id === updated.id) lightbox.value.currentItem = updated;
	// Con un filtro por etiqueta activo, editar las etiquetas cambia la membresía:
	// quitarle la última etiqueta que coincide saca la foto del filtro, y dejarla
	// en su lugar la mostraría de más, con el conteo de la línea de tiempo y
	// `currentPaths()` desfasados. Lo mismo con una búsqueda de texto activa: la
	// búsqueda unificada mira la nota y las etiquetas, así que quitarle la
	// palabra o la etiqueta que la hacía aparecer debe sacarla de los resultados
	// (si no, queda en la grilla y en `currentPaths()`, que alimenta los cambios
	// de fecha por lote). Reconsultar reacomoda todo (igual que al corregir la
	// fecha); sin filtro de etiqueta ni ese caso alcanza con cambiar el ítem en
	// su lugar, que es más barato y no reordena la grilla por un puntaje.
	const descriptionChanged = (previous?.description ?? null) !== (updated.description ?? null);
	const tagsChanged = !sameTags(previous?.tags, updated.tags);
	const textSearchActive = searchText.value.trim() !== '';
	if (activeTag.value || (textSearchActive && (descriptionChanged || tagsChanged))) {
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

// ─── Búsqueda unificada con autocompletado ───────────────────────────────────
// El texto y el rango de fechas los dibuja esta vista; la grilla los resuelve
// contra el índice (`ImageGrid.setSearch` / `setDateRange`). La búsqueda unificada
// mira el nombre del archivo, la nota y las etiquetas.
//
// El rebote y las sugerencias los maneja esta vista, no el `SearchField`
// (`:debounce="0"`): así un solo temporizador dispara a la vez la consulta de la
// grilla y la de sugerencias, y elegir una sugerencia puede cancelarlo sin que
// un rebote viejo pise después el texto con lo que había antes.
const searchText = ref('');
const dateFrom = ref('');
const dateTo = ref('');

const SEARCH_DEBOUNCE = 200;
const SUGGEST_LIMIT = 8;
let searchTimer: ReturnType<typeof setTimeout> | undefined;

// El cableado de combobox del `SearchField`: el id de la lista, cuál opción se
// recorre y si está desplegada. El id es único en el documento (`useId`), que es
// lo que hace que `aria-activedescendant` apunte a la lista correcta.
const listboxId = useId();
const suggestions = ref<SearchSuggestion[]>([]);
const suggestOpen = ref(false);
/** La opción recorrida con el teclado; -1 es «ninguna». */
const activeIndex = ref(-1);
// Token de la carga de sugerencias: una respuesta que llega tarde no pisa a una
// más nueva (el campo rebota y se escribe rápido).
let suggestToken = 0;
// La lista se cerró a propósito (elegir, Enter, Escape, clic afuera) y no debe
// reaparecer sola: ni una carga en vuelo ni el rebote pendiente la reabren hasta
// que la persona vuelva a escribir. El rebote comparte temporizador con la
// consulta de la grilla, que sí tiene que seguir corriendo; por eso se suprime
// sólo la parte de sugerencias en vez de cancelar el temporizador.
let suggestionsDismissed = false;
// Cuántas cargas de sugerencias están en vuelo. Mientras hay alguna, el clic
// afuera también tiene que cerrar, aunque la lista todavía no esté abierta (la
// primera búsqueda): si no, su respuesta abriría la lista después de que la
// persona ya se fue del campo.
let pendingFetches = 0;
const searchRoot = ref<HTMLElement | null>(null);

const activeOptionId = computed(() =>
	activeIndex.value >= 0 ? `${listboxId}-opt-${activeIndex.value}` : ''
);

/** La leyenda del tipo y los nombres localizados, para las sugerencias de tipo. */
function typeLabels() {
	return { image: t('views.gallery.filterImages'), video: t('views.gallery.filterVideos') };
}

/**
 * Esconde la lista sin marcarla como descartada: la usa un texto nuevo, que la
 * va a reabrir con sugerencias frescas en cuanto corra el rebote.
 */
function hideSuggestions() {
	suggestOpen.value = false;
	activeIndex.value = -1;
}

// El listener de clic afuera vive mientras la lista está abierta o hay una
// búsqueda en vuelo. `addEventListener` con la misma función no duplica, y
// quitar uno ausente no molesta, así que se puede reconciliar cuantas veces haga
// falta.
function syncOutsideListener() {
	if (suggestOpen.value || pendingFetches > 0) {
		document.addEventListener('pointerdown', onDocPointer);
	} else {
		document.removeEventListener('pointerdown', onDocPointer);
	}
}

async function fetchSuggestions(text: string) {
	// El token se toma al entrar, antes del corte por prefijo vacío, así una
	// respuesta tardía no pisa a una carga más nueva.
	const token = ++suggestToken;
	const prefix = text.trim();
	if (!prefix) {
		hideSuggestions();
		return;
	}
	const types = typeSuggestions(prefix, typeLabels(), t('views.gallery.suggestTypeCaption'));
	pendingFetches++;
	syncOutsideListener();
	try {
		let tags: SearchSuggestion[] = [];
		try {
			const paths = await invoke<string[]>('search_suggestions', {
				prefix,
				limit: SUGGEST_LIMIT,
			});
			tags = tagSuggestions(paths);
		} catch {
			// Sin sugerencias de etiquetas se sigue con las de tipo: el autocompletado
			// es una ayuda, no una condición para buscar.
			tags = [];
		}
		// Una respuesta vieja, o una que llega después de cerrar la lista a
		// propósito (elegir, Enter, Escape, clic afuera), no la abre.
		if (token !== suggestToken || suggestionsDismissed) return;
		suggestions.value = mergeSuggestions(types, tags, SUGGEST_LIMIT);
		suggestOpen.value = suggestions.value.length > 0;
		activeIndex.value = -1;
	} finally {
		// Se baja el pendiente con la lista ya decidida (abierta o no), así el
		// listener no se quita un instante para volver a ponerse.
		pendingFetches--;
		syncOutsideListener();
	}
}

/** Cierra la lista a propósito: no reaparece hasta que se vuelva a escribir. */
function closeSuggestions() {
	suggestionsDismissed = true;
	// Descarta una respuesta en vuelo; al rebote pendiente lo frena el flag.
	suggestToken++;
	hideSuggestions();
}

/**
 * Cada tecla: refleja el texto, esconde la lista vieja —obsoleta para el texto
 * nuevo— y rebota la consulta de la grilla y las sugerencias frescas.
 */
function onSearchInput(value: string) {
	searchText.value = value;
	// Escribir vuelve a habilitar las sugerencias y oculta la lista anterior, para
	// que una opción resaltada del texto viejo no se pueda elegir con Enter antes
	// de que llegue la lista nueva.
	suggestionsDismissed = false;
	hideSuggestions();
	clearTimeout(searchTimer);
	searchTimer = setTimeout(() => {
		gridRef.value?.setSearch(value);
		void fetchSuggestions(value);
	}, SEARCH_DEBOUNCE);
}

/** Enter o la cruz del campo: busca ya, sin esperar el rebote, y cierra la lista. */
function onSearchNow(value: string) {
	clearTimeout(searchTimer);
	searchText.value = value;
	gridRef.value?.setSearch(value);
	closeSuggestions();
}

/** Aplica una sugerencia: la etiqueta va como texto; el tipo, al filtro combinable. */
function pickSuggestion(suggestion: SearchSuggestion) {
	clearTimeout(searchTimer);
	closeSuggestions();
	if (suggestion.kind === 'type') {
		// El tipo es un filtro, no texto: se limpia lo escrito —que sólo servía para
		// llegar a la sugerencia— y se aplica el filtro de tipo.
		searchText.value = '';
		gridRef.value?.setSearch('');
		gridRef.value?.filterByType(suggestion.value);
	} else {
		searchText.value = suggestion.value;
		gridRef.value?.setSearch(suggestion.value);
	}
}

/** Recorre la lista con las flechas; desde «nada» baja a la primera y sube a la última. */
function moveActive(delta: number) {
	const n = suggestions.value.length;
	if (n === 0) return;
	activeIndex.value =
		activeIndex.value < 0 ? (delta > 0 ? 0 : n - 1) : (activeIndex.value + delta + n) % n;
}

/** Elige la opción recorrida, si hay una. */
function chooseActive() {
	if (activeIndex.value >= 0 && activeIndex.value < suggestions.value.length) {
		pickSuggestion(suggestions.value[activeIndex.value]);
	}
}

// Las teclas llegan por el `SearchField` (el foco vive en el campo, no en la
// lista). Enter con una opción recorrida corta el `search` del campo
// (`stopPropagation`) para que no busque el texto crudo encima de la elección;
// sin opción, lo deja buscar.
function onSearchKeydown(event: KeyboardEvent) {
	if (!suggestOpen.value || suggestions.value.length === 0) return;
	if (event.key === 'ArrowDown') {
		event.preventDefault();
		moveActive(1);
	} else if (event.key === 'ArrowUp') {
		event.preventDefault();
		moveActive(-1);
	} else if (event.key === 'Enter') {
		if (activeIndex.value >= 0) {
			event.preventDefault();
			event.stopPropagation();
			chooseActive();
		}
	} else if (event.key === 'Escape') {
		event.preventDefault();
		event.stopPropagation();
		closeSuggestions();
	}
}

/**
 * El índice de la opción bajo un evento del panel, leído del `data-index` del
 * `<li>`; `null` si el evento no cayó sobre una opción. El clic y el movimiento
 * del ratón se delegan al panel en vez de ir en cada `<li>`: así no hay
 * manejadores de ratón por fila sin su par de teclado (el teclado se atiende en
 * el campo), que es lo que marca la guardia de accesibilidad.
 */
function optionIndex(event: Event): number | null {
	const el = (event.target as HTMLElement | null)?.closest<HTMLElement>('[data-index]');
	if (!el) return null;
	const index = Number(el.dataset.index);
	return Number.isInteger(index) ? index : null;
}

function onListClick(event: MouseEvent) {
	const index = optionIndex(event);
	if (index !== null && index >= 0 && index < suggestions.value.length) {
		pickSuggestion(suggestions.value[index]);
	}
}

function onListMove(event: MouseEvent) {
	const index = optionIndex(event);
	if (index !== null) activeIndex.value = index;
}

// Un clic fuera del campo y su lista cierra las sugerencias, como cualquier
// desplegable. El listener sólo vive mientras la lista está abierta.
function onDocPointer(event: PointerEvent) {
	if (searchRoot.value && !searchRoot.value.contains(event.target as Node)) closeSuggestions();
}
// Abrir o cerrar la lista cambia si el listener hace falta; una carga en vuelo lo
// reconcilia por su cuenta en `fetchSuggestions`.
watch(suggestOpen, syncOutsideListener);
onUnmounted(() => {
	clearTimeout(searchTimer);
	document.removeEventListener('pointerdown', onDocPointer);
});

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

/** Terminó una importación: se avisa con el recuento y se refresca la lista de
 * carpetas (la importación creó una carpeta nueva en la biblioteca). */
function onImportCompleted(summary: { copied: number; skipped: number; errors: number }) {
	void loadFolders();
	if (summary.errors > 0) {
		notify(
			t('views.gallery.importDoneErrors')
				.replace('{0}', String(summary.copied))
				.replace('{1}', String(summary.skipped))
				.replace('{2}', String(summary.errors)),
			'error'
		);
		return;
	}
	notify(
		t('views.gallery.importDone')
			.replace('{0}', String(summary.copied))
			.replace('{1}', String(summary.skipped))
	);
}

function onImportFailed(message: string) {
	notify(t('views.gallery.importError').replace('{0}', message), 'error');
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

// ─── Selección y «agregar al álbum» ──────────────────────────────────────────
// El modo selección vive en la grilla (marca fotos en vez de abrir el visor);
// acá se enciende, se muestra la barra con el conteo y se vuelca la selección a
// un álbum. Los estados se leen de la grilla por `defineExpose`, igual que
// `isLoading`.
const { listAlbums, createAlbum, addToAlbum } = useAlbums();

const selecting = computed(() => Boolean(gridRef.value?.selectionMode));
const selectionCount = computed(() => gridRef.value?.selectionCount ?? 0);

function toggleSelecting() {
	if (selecting.value) gridRef.value?.exitSelection();
	else gridRef.value?.enterSelection();
}

// ─── Culling: vaciar las rechazadas a la papelera ────────────────────────────
// Las marcas pick/reject las ponen la grilla y el visor por el store compartido;
// acá sólo se ofrece la acción en lote cuando hay rechazadas y se confirma antes
// de borrar. Van a la papelera del sistema, así que se puede deshacer desde ahí.
const { rejectCount, trashRejected } = useCulling();
const trashOpen = ref(false);
const trashing = ref(false);

function openTrashRejected() {
	if (rejectCount.value > 0) trashOpen.value = true;
}

async function confirmTrashRejected() {
	if (trashing.value) return;
	trashing.value = true;
	try {
		const report = await trashRejected();
		trashOpen.value = false;
		// `undefined` = no había ninguna o falló entero (ya se avisó).
		if (!report) return;
		// Varias fotos salen del índice: recargar es más simple y correcto que
		// sacarlas a mano de la grilla.
		await gridRef.value?.loadImages();
		if (report.trashed > 0) {
			notify(t('views.gallery.cull.done').replace('{0}', String(report.trashed)));
		}
		if (report.failed.length > 0) {
			notify(
				t('views.gallery.cull.someFailed').replace('{0}', String(report.failed.length)),
				'error'
			);
		}
	} finally {
		trashing.value = false;
	}
}

const addOpen = ref(false);
const albumsForAdd = ref<Album[]>([]);
const albumsLoadError = ref('');
const newAlbumName = ref('');
const adding = ref(false);
// Token de la carga de la lista: si se crea un álbum mientras `listAlbums()` está
// en vuelo, el token se invalida y el resultado que llega tarde no pisa la lista
// (que ya tiene el álbum nuevo).
let albumsLoadToken = 0;
const canCreateAlbum = computed(
	() => normalizeAlbumName(newAlbumName.value) !== '' && !adding.value
);

async function openAddToAlbum() {
	if (selectionCount.value === 0) return;
	newAlbumName.value = '';
	albumsLoadError.value = '';
	addOpen.value = true;
	const token = ++albumsLoadToken;
	try {
		const list = await listAlbums();
		if (token === albumsLoadToken) albumsForAdd.value = list;
	} catch (e) {
		if (token === albumsLoadToken) {
			albumsForAdd.value = [];
			albumsLoadError.value = t('views.gallery.addToAlbum.loadError').replace('{0}', () =>
				String(e)
			);
		}
	}
}

/** Los ids de lo que está marcado ahora en la grilla. */
function currentSelectionIds(): number[] {
	return (gridRef.value?.selectedItems() ?? []).map((item: MediaItem) => item.id);
}

/**
 * Vuelca `ids` a `albumId`, avisa cuántas entraron y cierra. Los ids se pasan
 * (no se releen acá): entre que se eligió el álbum y que resuelve el `invoke`, la
 * persona podría cambiar la marcación, y el lote tiene que caer sobre lo que
 * confirmó.
 */
async function addSelectionTo(albumId: number, ids: number[]) {
	if (ids.length === 0 || adding.value) return;
	adding.value = true;
	try {
		const added = await addToAlbum(albumId, ids);
		addOpen.value = false;
		gridRef.value?.exitSelection();
		notify(t('views.gallery.addToAlbum.done').replace('{0}', String(added)));
	} catch (e) {
		notify(
			t('views.gallery.addToAlbum.error').replace('{0}', () => String(e)),
			'error'
		);
	} finally {
		adding.value = false;
	}
}

/**
 * Crea un álbum nuevo con el nombre escrito y le vuelca la selección. Congela los
 * ids antes de crear (la marcación podría cambiar durante el `await`); si la
 * persona cerró el diálogo mientras se creaba, el álbum queda creado pero no se
 * agrega nada. El álbum nuevo se suma a la lista y queda visible: si el agregado
 * falla, sirve de destino para reintentar en vez de crear otro álbum homónimo.
 */
async function createAlbumAndAdd() {
	if (!canCreateAlbum.value) return;
	const ids = currentSelectionIds();
	adding.value = true;
	try {
		const album = await createAlbum(newAlbumName.value);
		// El álbum existe: invalidar una carga de lista en vuelo (que llegaría sin él
		// y lo borraría) y limpiar un error de carga previo que ocultaría la lista.
		albumsLoadToken++;
		albumsLoadError.value = '';
		albumsForAdd.value = [...albumsForAdd.value, album];
		newAlbumName.value = '';
		// `addSelectionTo` toma su propio `adding`; se libera antes para no trabarlo.
		adding.value = false;
		// Si se canceló mientras se creaba, no se agrega: el álbum ya quedó creado.
		if (!addOpen.value) return;
		await addSelectionTo(album.id, ids);
	} catch (e) {
		adding.value = false;
		notify(
			t('views.gallery.addToAlbum.error').replace('{0}', () => String(e)),
			'error'
		);
	}
}

// ─── Exportar la selección ───────────────────────────────────────────────────
// Tres formas de sacar lo elegido hacia afuera (galería web, collage u hoja de
// contacto). Se elige el modo en el diálogo y, al confirmar, se pide la carpeta
// de destino con el selector nativo y se dispara `export_selection` en el
// backend, que resuelve las rutas contra el índice, reúsa las miniaturas y
// escribe la salida. El trabajo pesado (componer, escribir) corre en un hilo
// aparte del backend; acá sólo se avisa el resultado.
type ExportMode = 'web' | 'collage' | 'contactSheet';

interface ExportReport {
	outputPath: string;
	exported: number;
	skipped: Array<{ path: string; reason: string }>;
}

const exportOpen = ref(false);
const exportMode = ref<ExportMode>('web');
const exportTitle = ref('');
const exportColumns = ref(4);
const exporting = ref(false);

const exportModeOptions = computed(() => [
	{ label: t('views.gallery.export.modeWeb'), value: 'web' },
	{ label: t('views.gallery.export.modeCollage'), value: 'collage' },
	{ label: t('views.gallery.export.modeContactSheet'), value: 'contactSheet' },
]);

function openExport() {
	if (selectionCount.value === 0) return;
	exportTitle.value = '';
	exportOpen.value = true;
}

function onExportModeChange(value: string) {
	exportMode.value = value as ExportMode;
}

/**
 * Pide la carpeta de destino y exporta lo elegido en el modo actual. Los ids se
 * congelan antes de abrir el selector: entre que se abre y se confirma, la
 * persona podría cambiar la marcación, y el lote tiene que caer sobre lo que
 * confirmó. Cancelar el selector no exporta nada ni toca el estado.
 */
async function runExport() {
	if (exporting.value) return;
	const items: MediaItem[] = gridRef.value?.selectedItems() ?? [];
	const paths = items.map((item) => item.original_path);
	if (paths.length === 0) return;

	let destination: string | null = null;
	try {
		const picked = await openFolderDialog({
			directory: true,
			multiple: false,
			title: t('views.gallery.export.destTitle'),
		});
		destination = typeof picked === 'string' ? picked : null;
	} catch (e) {
		notify(
			t('views.gallery.export.error').replace('{0}', () => String(e)),
			'error'
		);
		return;
	}
	// Se canceló el selector: no se exporta nada.
	if (!destination) return;

	exporting.value = true;
	try {
		const report = await invoke<ExportReport>('export_selection', {
			request: {
				paths,
				mode: exportMode.value,
				destination,
				title: exportTitle.value.trim() || null,
				columns: exportColumns.value > 0 ? exportColumns.value : null,
			},
		});
		exportOpen.value = false;
		gridRef.value?.exitSelection();
		notify(t('views.gallery.export.done').replace('{0}', String(report.exported)));
		if (report.skipped.length > 0) {
			notify(
				t('views.gallery.export.someSkipped').replace('{0}', String(report.skipped.length)),
				'error'
			);
		}
	} catch (e) {
		notify(
			t('views.gallery.export.error').replace('{0}', () => String(e)),
			'error'
		);
	} finally {
		exporting.value = false;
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
        <ActionButton variant="secondary" icon="document-save" :label="t('views.gallery.import')" @click="gridRef?.importMedia()" />
        <ActionButton variant="secondary" icon="view-grid" :label="t('views.gallery.filterAll')" @click="gridRef?.filterByType('all')" />
        <ActionButton variant="secondary" icon="image-x-generic" :label="t('views.gallery.filterImages')" @click="gridRef?.filterByType('image')" />
        <ActionButton variant="secondary" icon="video-x-generic" :label="t('views.gallery.filterVideos')" @click="gridRef?.filterByType('video')" />
        <ActionButton variant="secondary" icon="document-open-recent" :label="t('views.gallery.shiftDates')" :disabled="Boolean(gridRef?.isLoading || gridRef?.error)" @click="openShift" />
        <ActionButton variant="secondary" icon="edit-copy" :label="t('views.gallery.duplicates')" @click="router.push({ name: 'duplicates' })" />
        <ActionButton variant="secondary" icon="mark-location" :label="t('views.gallery.map')" @click="router.push({ name: 'map' })" />
        <ActionButton variant="secondary" icon="tag" :label="t('views.gallery.tags')" @click="router.push({ name: 'tags' })" />
        <ActionButton variant="secondary" icon="folder" :label="t('views.gallery.albums')" @click="router.push({ name: 'albums' })" />
        <ActionButton variant="secondary" icon="object-select" :label="t('views.gallery.select')" :pressed="selecting" @click="toggleSelecting" />
        <ActionButton variant="secondary" icon="media-playback-start" :label="t('views.gallery.slideshow.start')" :disabled="Boolean(gridRef?.isLoading || gridRef?.error)" @click="startSlideshow" />
        <!-- Vaciar las rechazadas del culling a la papelera. Sólo aparece cuando
             hay alguna marcada; el conteo va en la etiqueta. -->
        <ActionButton
          v-if="rejectCount > 0"
          variant="secondary"
          icon="user-trash"
          :label="t('views.gallery.cull.trashRejected').replace('{0}', String(rejectCount))"
          @click="openTrashRejected"
        />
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
      <!-- Campo de búsqueda unificado con autocompletado. El rebote y la lista
           los maneja la vista (`:debounce="0"`); el campo aporta el cableado de
           combobox (`listbox-id` / `active-option-id` / `expanded`) y reenvía las
           teclas para recorrer y elegir. -->
      <div ref="searchRoot" class="relative min-w-0 flex-1 basis-48">
        <SearchField
          :model-value="searchText"
          :placeholder="t('views.gallery.searchPlaceholder')"
          :label="t('views.gallery.searchLabel')"
          :debounce="0"
          :busy="Boolean(gridRef?.isLoading)"
          :listbox-id="listboxId"
          :expanded="suggestOpen"
          :active-option-id="activeOptionId"
          autocomplete="off"
          @update:model-value="onSearchInput"
          @search="onSearchNow"
          @keydown="onSearchKeydown"
        />
        <!-- La lista de sugerencias, dibujada por la página (no por el sistema)
             con la forma del desplegable del sistema (decisión 8): panel
             `ui-float`, opciones `rounded-corner-m`, la recorrida con el velo
             `ui-hover` y el anillo de foco. El clic y el movimiento del ratón se
             atienden en el panel (no en cada `<li>`), que también lleva las teclas
             de respaldo: así una opción no queda con eventos de ratón sin su par
             de teclado (el teclado se atiende en el campo). -->
        <div
          v-if="suggestOpen"
          class="absolute left-0 z-30 mt-1 w-full min-w-[min(18rem,calc(100vw-16px))] max-w-[calc(100vw-16px)] rounded-corner-l border border-ui-line bg-ui-float text-tx-main shadow-surface-m"
          @mousedown.prevent
          @click="onListClick"
          @mousemove="onListMove"
          @keydown.down.prevent="moveActive(1)"
          @keydown.up.prevent="moveActive(-1)"
          @keydown.enter.prevent="chooseActive"
          @keydown.escape.prevent="closeSuggestions"
        >
          <ul
            :id="listboxId"
            role="listbox"
            :aria-label="t('views.gallery.searchLabel')"
            class="max-h-72 overflow-y-auto p-1"
          >
            <li
              v-for="(suggestion, index) in suggestions"
              :id="`${listboxId}-opt-${index}`"
              :key="`${suggestion.kind}:${suggestion.value}`"
              :data-index="index"
              role="option"
              :aria-selected="index === activeIndex"
              class="flex min-h-8 cursor-pointer items-center gap-2 rounded-corner-m px-3 py-1 text-label-m text-tx-main transition-colors duration-200 ease-ui"
              :class="
                index === activeIndex
                  ? 'bg-ui-hover outline-2 -outline-offset-2 outline-ui-focus'
                  : 'hover:bg-ui-hover'
              "
            >
              <ThemeIcon
                :name="
                  suggestion.kind === 'tag'
                    ? 'tag'
                    : suggestion.value === 'image'
                      ? 'image-x-generic'
                      : 'video-x-generic'
                "
                type="symbol"
                :size="16"
                class="shrink-0 opacity-60"
                alt=""
              />
              <span class="min-w-0 flex-1 truncate">{{ suggestion.label }}</span>
              <span v-if="suggestion.detail" class="shrink-0 truncate text-body-xs text-tx-muted">
                {{ suggestion.detail }}
              </span>
            </li>
          </ul>
        </div>
      </div>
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

    <!-- Barra de selección: aparece en modo selección, con el conteo y la acción
         de volcar lo elegido a un álbum. -->
    <div
      v-if="selecting"
      class="flex shrink-0 flex-wrap items-center gap-2 border-t border-ui-line px-4 py-2"
    >
      <span class="text-label-m text-tx-muted">
        {{ t('views.gallery.selection.count').replace('{0}', String(selectionCount)) }}
      </span>
      <div class="flex-1"></div>
      <ActionButton
        variant="primary"
        icon="list-add"
        :label="t('views.gallery.selection.addToAlbum')"
        :disabled="selectionCount === 0"
        @click="openAddToAlbum"
      />
      <ActionButton
        variant="secondary"
        icon="document-send"
        :label="t('views.gallery.selection.export')"
        :disabled="selectionCount === 0"
        @click="openExport"
      />
      <ActionButton
        variant="ghost"
        :label="t('views.gallery.selection.cancel')"
        @click="toggleSelecting"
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
          @import-completed="onImportCompleted"
          @import-failed="onImportFailed"
          @metadata-updated="onMetadataUpdated"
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

    <!-- Presentación a pantalla completa sobre la fuente actual. -->
    <Slideshow
      :is-open="slideshow.isOpen"
      :items="slideshow.items"
      @close="slideshow.isOpen = false"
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

    <!-- Vaciar las rechazadas a la papelera: confirma con el conteo antes de
         borrar. Van a la papelera del sistema, así que se puede deshacer. -->
    <Dialog :open="trashOpen" @update:open="trashOpen = $event">
      <DialogContent size="sm" :aria-label="t('views.gallery.cull.confirmTitle')">
        <DialogHeader>
          <DialogTitle>{{ t('views.gallery.cull.confirmTitle') }}</DialogTitle>
        </DialogHeader>
        <DialogBody>
          <p class="text-body-m text-tx-muted">
            {{ t('views.gallery.cull.confirmBody').replace('{0}', String(rejectCount)) }}
          </p>
        </DialogBody>
        <DialogFooter>
          <ActionButton variant="ghost" :label="t('views.gallery.cull.cancel')" @click="trashOpen = false" />
          <ActionButton
            variant="primary"
            icon="user-trash"
            :label="t('views.gallery.cull.confirm')"
            :disabled="trashing"
            @click="confirmTrashRejected"
          />
        </DialogFooter>
      </DialogContent>
    </Dialog>

    <!-- Agregar la selección a un álbum: elegir uno de la lista o crear uno nuevo
         con el nombre escrito. -->
    <Dialog :open="addOpen" @update:open="(open) => { if (!open) addOpen = false; }">
      <DialogContent size="md" :aria-label="t('views.gallery.addToAlbum.title')">
        <DialogHeader>
          <DialogTitle>{{ t('views.gallery.addToAlbum.title') }}</DialogTitle>
        </DialogHeader>
        <DialogBody>
          <p class="mb-3 text-body-m text-tx-muted">
            {{ t('views.gallery.addToAlbum.summary').replace('{0}', String(selectionCount)) }}
          </p>
          <div class="mb-3 flex items-end gap-2">
            <TextInput
              v-model="newAlbumName"
              class="min-w-0 flex-1"
              :aria-label="t('views.gallery.addToAlbum.newLabel')"
              :placeholder="t('views.gallery.addToAlbum.newPlaceholder')"
              @keydown.enter.prevent="createAlbumAndAdd"
            />
            <ActionButton
              variant="secondary"
              icon="folder-new"
              :label="t('views.gallery.addToAlbum.create')"
              :disabled="!canCreateAlbum"
              @click="createAlbumAndAdd"
            />
          </div>
          <AlertMessage v-if="albumsLoadError" tone="error" icon="dialog-error">{{ albumsLoadError }}</AlertMessage>
          <EmptyState
            v-else-if="albumsForAdd.length === 0"
            icon="folder"
            :title="t('views.gallery.addToAlbum.none')"
          />
          <ul v-else class="max-h-64 space-y-1 overflow-y-auto">
            <li v-for="album in albumsForAdd" :key="album.id">
              <button
                type="button"
                class="flex w-full items-center justify-between gap-2 rounded-corner-m px-3 py-2 text-left text-tx-main transition-colors duration-150 hover:bg-ui-hover"
                :disabled="adding"
                @click="addSelectionTo(album.id, currentSelectionIds())"
              >
                <span class="min-w-0 truncate text-body-m">{{ album.name }}</span>
                <Chip :label="String(album.item_count)" />
              </button>
            </li>
          </ul>
        </DialogBody>
        <DialogFooter>
          <ActionButton variant="ghost" :label="t('views.gallery.addToAlbum.cancel')" @click="addOpen = false" />
        </DialogFooter>
      </DialogContent>
    </Dialog>

    <!-- Exportar la selección: elegir el modo (galería web, collage u hoja de
         contacto) y, al confirmar, la carpeta de destino. El título va en la
         galería y la hoja; las columnas, en el collage y la hoja. -->
    <Dialog :open="exportOpen" @update:open="(open) => { if (!open) exportOpen = false; }">
      <DialogContent size="md" :aria-label="t('views.gallery.export.title')">
        <DialogHeader>
          <DialogTitle>{{ t('views.gallery.export.title') }}</DialogTitle>
        </DialogHeader>
        <DialogBody>
          <p class="mb-3 text-body-m text-tx-muted">
            {{ t('views.gallery.export.summary').replace('{0}', String(selectionCount)) }}
          </p>
          <div class="mb-3">
            <SelectField
              class="text-label-m"
              :model-value="exportMode"
              :options="exportModeOptions"
              :label="t('views.gallery.export.modeLabel')"
              @update:model-value="onExportModeChange"
            />
          </div>
          <div v-if="exportMode !== 'collage'" class="mb-3">
            <TextInput
              v-model="exportTitle"
              class="w-full"
              :aria-label="t('views.gallery.export.titleLabel')"
              :placeholder="t('views.gallery.export.titlePlaceholder')"
            />
          </div>
          <div
            v-if="exportMode !== 'web'"
            class="mb-1 flex flex-col gap-1 text-label-s text-tx-muted"
          >
            <span>{{ t('views.gallery.export.columns') }}</span>
            <NumberField
              v-model="exportColumns"
              class="w-20"
              :aria-label="t('views.gallery.export.columns')"
            />
          </div>
          <p class="mt-2 text-label-s text-tx-muted">{{ t('views.gallery.export.hint') }}</p>
        </DialogBody>
        <DialogFooter>
          <ActionButton
            variant="ghost"
            :label="t('views.gallery.export.cancel')"
            @click="exportOpen = false"
          />
          <ActionButton
            variant="primary"
            icon="document-send"
            :label="t('views.gallery.export.choose')"
            :disabled="exporting || selectionCount === 0"
            @click="runExport"
          />
        </DialogFooter>
      </DialogContent>
    </Dialog>
  </div>
</template>
