<script setup lang="ts">
/** biome-ignore-all lint/style/useVueMultiWordComponentNames: la regla existe para
 * que el nombre de un componente no choque con un elemento HTML. Ninguno de estos
 * lo es, y renombrarlo obligaría a tocar cada uso sin ganar nada. */
/**
 * La foto o el video, a pantalla completa.
 *
 * **Es un diálogo**, y lo dibuja la librería: el foco entra al abrirlo, el Tab
 * da la vuelta adentro en vez de seguir por la grilla de atrás, Escape lo
 * cierra y al cerrarse el foco vuelve a la miniatura de la que salió. Antes era
 * un `div` con un velo: no se anunciaba como nada, el foco nunca entraba, y
 * salir con el teclado obligaba a tabular por las trescientas miniaturas que
 * quedaban debajo.
 *
 * `size="full"` es para que la librería no traiga su caja centrada —ancho
 * máximo, borde, relleno—: acá el diálogo **es** la pantalla, y el fondo lo
 * pone la clase que se le pasa.
 *
 * El comentario va acá y no arriba de la raíz de la plantilla: un comentario
 * ahí la convierte en un fragmento y se pierde la raíz.
 */
import { convertFileSrc, invoke } from '@tauri-apps/api/core';
import { open as shellOpen } from '@tauri-apps/plugin-shell';
import { useI18n } from '@vasakgroup/tauri-plugin-i18n';
import {
	ActionButton,
	Badge,
	Checkbox,
	Chip,
	Dialog,
	DialogContent,
	EmptyState,
	NumberField,
	SeekBar,
	SegmentedControl,
	Slider,
	TextArea,
	TextInput,
} from '@vasakgroup/vue-libvasak';
import { computed, onMounted, onUnmounted, ref, watch } from 'vue';
import ImageEditor from '@/components/ImageEditor.vue';
import LocationMiniMap from '@/components/LocationMiniMap.vue';
import {
	type CaptureDateFields,
	effectiveCreatedAt,
	isValidDate,
	isValidTime,
	parseCreatedAt,
	useCaptureDate,
} from '@/composables/useCaptureDate';
import { type CullMark, cullingActionForKey, useCulling } from '@/composables/useCulling';
import { useEmbeddedMap } from '@/composables/useEmbeddedMap';
import { useGalleryContextMenu } from '@/composables/useGalleryContextMenu';
import { isIdentity } from '@/composables/useImageEditor';
import {
	addTag,
	MAX_RATING,
	nextRating,
	normalizeDescription,
	removeTag,
	useMediaMetadata,
} from '@/composables/useMediaMetadata';
import { useMonthLabels } from '@/composables/useMonthLabels';
import { usePhotoMetadata } from '@/composables/usePhotoMetadata';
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
	type PhotoMetadata,
} from '@/tools/exif-format';
import { fullViewPath } from '@/tools/image-formats';
import type { DatePrecision, EditSettings, LightboxProps, MediaItem } from '@/types/gallery';

// ─── Props & Emits ────────────────────────────────────────────────────────────

const props = defineProps<LightboxProps>();

const emit = defineEmits<{
	close: [];
	navigate: [item: MediaItem];
	/** El puntaje o las etiquetas de la imagen cambiaron y ya están guardados. */
	'metadata-updated': [item: MediaItem];
	/**
	 * La fecha de captura cambió y ya está guardada. Es un evento aparte porque la
	 * fecha efectiva ordena, agrupa y filtra: la grilla tiene que reconsultar, no
	 * sólo reemplazar el ítem en su lugar como con el puntaje o las etiquetas.
	 */
	'capture-date-updated': [item: MediaItem];
}>();

const { t } = useI18n();

// ─── Navegación ───────────────────────────────────────────────────────────────

const currentIndex = computed(() => props.items.findIndex((i) => i.id === props.currentItem?.id));

const hasPrev = computed(() => currentIndex.value > 0);
const hasNext = computed(() => currentIndex.value < props.items.length - 1);

function navigatePrev() {
	if (hasPrev.value) emit('navigate', props.items[currentIndex.value - 1]);
}

function navigateNext() {
	if (hasNext.value) emit('navigate', props.items[currentIndex.value + 1]);
}

// ─── Zoom & Pan (solo imágenes) ───────────────────────────────────────────────

const scale = ref(1);
const translateX = ref(0);
const translateY = ref(0);
const isDragging = ref(false);

const MIN_SCALE = 0.5;
const MAX_SCALE = 8;
const ZOOM_STEP = 0.15;

let dragStart = { x: 0, y: 0, tx: 0, ty: 0 };

const imageTransform = computed(
	() => `translate(${translateX.value}px, ${translateY.value}px) scale(${scale.value})`
);

const imageCursor = computed(() => {
	if (scale.value > 1) return isDragging.value ? 'grabbing' : 'grab';
	return 'default';
});

function resetZoom() {
	scale.value = 1;
	translateX.value = 0;
	translateY.value = 0;
}

function onWheel(e: WheelEvent) {
	e.preventDefault();
	const delta = e.deltaY < 0 ? ZOOM_STEP : -ZOOM_STEP;
	scale.value = Math.min(MAX_SCALE, Math.max(MIN_SCALE, scale.value + delta));
	// Si vuelve a escala 1, centrar
	if (scale.value <= 1) {
		scale.value = 1;
		translateX.value = 0;
		translateY.value = 0;
	}
}

function onMouseDown(e: MouseEvent) {
	if (scale.value <= 1) return;
	e.preventDefault();
	isDragging.value = true;
	dragStart = { x: e.clientX, y: e.clientY, tx: translateX.value, ty: translateY.value };
}

function onMouseMove(e: MouseEvent) {
	if (!isDragging.value) return;
	translateX.value = dragStart.tx + (e.clientX - dragStart.x);
	translateY.value = dragStart.ty + (e.clientY - dragStart.y);
}

function onMouseUp() {
	isDragging.value = false;
}

// ─── Video player state ───────────────────────────────────────────────────────

const videoRef = ref<HTMLVideoElement | null>(null);
const isPlaying = ref(false);
const isMuted = ref(true); // arranca muted para permitir autoplay
const currentTime = ref(0);
const duration = ref(0);
const volume = ref(1);
const showControls = ref(true);
const videoErrorKey = ref<string | null>(null);
let controlsTimer: ReturnType<typeof setTimeout> | null = null;
// Evita llamar play() mientras ya hay una Promise pendiente
let playPromise: Promise<void> | null = null;

function togglePlay() {
	if (!videoRef.value) return;
	const video = videoRef.value;

	// Si el video no tiene datos suficientes todavía, ignorar
	if (video.readyState < HTMLMediaElement.HAVE_FUTURE_DATA) return;

	if (video.paused) {
		playPromise = video
			.play()
			.catch((err) => {
				console.warn('Video play failed:', err);
			})
			.finally(() => {
				playPromise = null;
			});
	} else {
		// Solo pausar si no hay un play() en vuelo
		if (playPromise) {
			playPromise.then(() => video.pause());
		} else {
			video.pause();
		}
	}
}

function toggleMute() {
	if (!videoRef.value) return;
	videoRef.value.muted = !videoRef.value.muted;
	isMuted.value = videoRef.value.muted;
}

function onTimeUpdate() {
	if (!videoRef.value) return;
	currentTime.value = videoRef.value.currentTime;
}

function onLoadedMetadata() {
	if (!videoRef.value) return;
	duration.value = videoRef.value.duration;
	isPlaying.value = !videoRef.value.paused;
}

function onVideoPlay() {
	isPlaying.value = true;
}
function onVideoPause() {
	isPlaying.value = false;
}

// Se guarda la clave, no el texto: así el mensaje sigue al idioma activo
// aunque el error haya ocurrido antes de cambiarlo.
const MEDIA_ERR_KEYS: Record<number, string> = {
	1: 'components.lightbox.videoErrors.aborted',
	2: 'components.lightbox.videoErrors.network',
	3: 'components.lightbox.videoErrors.decode',
	4: 'components.lightbox.videoErrors.format',
};

function onVideoError(e: Event) {
	const video = e.target as HTMLVideoElement;
	const code = video.error?.code;
	videoErrorKey.value = MEDIA_ERR_KEYS[code ?? 0] ?? 'components.lightbox.videoErrors.unknown';
	isPlaying.value = false;
}

async function openWithSystem() {
	if (!props.currentItem) return;
	try {
		await shellOpen(props.currentItem.original_path);
	} catch (err) {
		console.error('Failed to open with system player:', err);
	}
}

/** Al soltar la barra: a dónde saltar, en segundos. */
function seekTo(seconds: number) {
	if (!videoRef.value) return;
	videoRef.value.currentTime = seconds;
	currentTime.value = seconds;
}

function setVolume(val: number) {
	volume.value = val;
	if (!videoRef.value) return;
	videoRef.value.volume = val;
	isMuted.value = val === 0;
}

/** Lo que oye un lector de pantalla en el volumen: «60 %» y no «0.6». */
const volumeText = (val: number) => `${Math.round(val * 100)} %`;

function resetControlsTimer() {
	showControls.value = true;
	if (controlsTimer) clearTimeout(controlsTimer);
	controlsTimer = setTimeout(() => {
		if (isPlaying.value) showControls.value = false;
	}, 3000);
}

// ─── Puntaje y etiquetas (solo imágenes) ──────────────────────────────────────

const { saveRating, saveTags, saveDescription } = useMediaMetadata();

const rating = ref<number | null>(null);
const tags = ref<string[]>([]);
const newTag = ref('');
/** El borrador de la descripción, que se guarda al salir del campo. */
const description = ref('');
/**
 * Los guardados de la descripción se serializan en una cola, como los de las
 * etiquetas: si dos ediciones rápidas salieran en paralelo podrían escribirse al
 * revés y ganar la vieja.
 */
let descriptionQueue: Promise<unknown> = Promise.resolve();
/**
 * El último valor de descripción **pedido a guardar**, ya normalizado, **por
 * foto** (clave `photoKey`). Se compara contra él —no contra el prop, que llega
 * atrasado— para no re-guardar lo mismo y para que una restauración al valor
 * viejo, hecha antes de que vuelva un guardado anterior, igual se guarde. Es por
 * foto y no un único valor: si no, navegar a otra foto y volver con un guardado
 * de la primera todavía en vuelo reseteaba la comparación desde el prop atrasado,
 * y ese guardado pendiente podía pisar una restauración posterior. Sin entrada
 * para una foto, lo confirmado es el prop ([`confirmedDescription`]).
 */
const requestedDescriptions = new Map<string, string | null>();

/**
 * Sincroniza el estado local con `currentItem`. Con la misma foto y guardados
 * de etiquetas en vuelo (`keepPendingTags`) no se pisa `tags`: la metadata que
 * llega es el eco de un guardado anterior y va atrasada respecto de las
 * ediciones optimistas pendientes; pisarla perdería una edición. Al cambiar de
 * foto siempre se sincroniza todo (los pendientes de la anterior se descartan).
 */
function syncMetadata(keepPendingTags = false) {
	rating.value = props.currentItem?.rating ?? null;
	// El borrador de la descripción se descarta sólo al cambiar de foto (cuando
	// `keepPendingTags` es `false`): con la misma foto, lo que llega es el eco de
	// un guardado y pisarlo borraría lo que se está escribiendo.
	if (!keepPendingTags) {
		// Al cambiar de foto el borrador muestra el último valor pedido para ESA
		// foto si hay uno en vuelo (volver a ella no lo pierde), y si no, su nota
		// confirmada. No se resetea nada global: la comparación es por foto.
		const item = props.currentItem;
		const key = item ? photoKey(item) : null;
		description.value =
			key && requestedDescriptions.has(key)
				? (requestedDescriptions.get(key) ?? '')
				: (item?.description ?? '');
	}
	if (keepPendingTags && pendingFor(props.currentItem) > 0) return;
	tags.value = [...(props.currentItem?.tags ?? [])];
}

syncMetadata();

/** Misma foto: la identidad es el id y la ruta, no la referencia del objeto. */
function isSamePhoto(a: MediaItem | null | undefined, b: MediaItem | null | undefined) {
	return !!a && !!b && a.id === b.id && a.original_path === b.original_path;
}

/**
 * Avisa del guardado para la foto que se guardó, no para la que se mira ahora:
 * si se navegó mientras volvía la respuesta, la grilla igual actualiza la
 * correcta por id. Parte de la versión más nueva que tenga el padre, para no
 * pisar con un puntaje o etiquetas viejos lo que se guardó mientras tanto.
 */
function emitUpdated(saved: MediaItem, patch: Partial<MediaItem>) {
	const base = props.items.find((i) => i.id === saved.id) ?? saved;
	emit('metadata-updated', { ...base, ...patch });
}

async function rate(star: number) {
	const target = props.currentItem;
	if (!target) return;
	const saved = await saveRating(target.original_path, nextRating(rating.value, star));
	if (saved === undefined) return;
	// Si ya se cambió de foto, el estado local es de otra: no se toca.
	if (isSamePhoto(props.currentItem, target)) rating.value = saved;
	emitUpdated(target, { rating: saved });
}

/**
 * Fija el puntaje a un valor exacto (0 lo quita), para las teclas `0`–`5`: a
 * diferencia del clic en una estrella, que alterna, apretar un número pone ese
 * puntaje directo. Reusa el mismo `saveRating`.
 */
async function setRatingTo(value: number) {
	const target = props.currentItem;
	if (!target) return;
	const saved = await saveRating(target.original_path, value === 0 ? null : value);
	if (saved === undefined) return;
	if (isSamePhoto(props.currentItem, target)) rating.value = saved;
	emitUpdated(target, { rating: saved });
}

// ─── Marca de culling (elegida/rechazada) ───────────────────────────────────────
// Las marcas son de la sesión y se comparten con la grilla por el mismo store.
const { markOf, applyMark, unflag } = useCulling();
const currentMark = computed(() => (props.currentItem ? markOf(props.currentItem.id) : undefined));

/** Marca la foto abierta (con el interruptor de la marca: apretar la misma la quita). */
function mark(value: CullMark) {
	if (props.currentItem) applyMark(props.currentItem, value);
}

/**
 * Las ediciones de etiquetas se serializan: se muestran de forma optimista
 * (así la próxima edición parte de la lista nueva y no de una vieja) y los
 * guardados se encadenan en una cola para que lleguen al disco en orden. Cada
 * pedido lleva la lista acumulada, así `A` y después `B` guardan `[A]` y
 * `[A, B]`, no `[A]` y `[B]`. Con ediciones en vuelo no se pisa la lista local
 * con la respuesta de una anterior; si falla, se vuelve a lo último confirmado.
 */
let tagsQueue: Promise<unknown> = Promise.resolve();
/**
 * Guardados de etiquetas en vuelo **contados por foto**, no en un único total.
 * Con un contador global, navegar a otra foto con guardados de la anterior
 * todavía en vuelo demoraba el eco de la nueva (`tags.value = saved`) hasta que
 * bajaran los pendientes de la otra. Con la cuenta por identidad de foto, cada
 * una resuelve su eco cuando se vacían los suyos, sin esperar a las demás. El
 * mapa se mantiene acotado: la clave se borra al llegar a cero.
 */
const pendingTagSaves = new Map<string, number>();

/** La clave de una foto en el mapa de pendientes: su identidad (id + ruta). */
function photoKey(item: MediaItem) {
	return `${item.id}\n${item.original_path}`;
}

function pendingFor(item: MediaItem | null | undefined) {
	return item ? (pendingTagSaves.get(photoKey(item)) ?? 0) : 0;
}

function incPending(item: MediaItem) {
	const key = photoKey(item);
	pendingTagSaves.set(key, (pendingTagSaves.get(key) ?? 0) + 1);
}

function decPending(item: MediaItem) {
	const key = photoKey(item);
	const left = (pendingTagSaves.get(key) ?? 0) - 1;
	if (left > 0) pendingTagSaves.set(key, left);
	else pendingTagSaves.delete(key);
}

async function updateTags(next: string[]) {
	const target = props.currentItem;
	if (!target) return;
	tags.value = next;
	incPending(target);
	const request = tagsQueue.then(() => saveTags(target.original_path, next));
	tagsQueue = request.catch(() => undefined);
	let saved: string[] | undefined;
	try {
		saved = await request;
	} finally {
		decPending(target);
	}
	const sameNow = isSamePhoto(props.currentItem, target);
	if (saved === undefined) {
		// Falló: sin más guardados en vuelo de ESTA foto, se vuelve a lo confirmado.
		if (sameNow && pendingFor(target) === 0) {
			tags.value = [...(props.items.find((i) => i.id === target.id)?.tags ?? target.tags ?? [])];
		}
		return;
	}
	if (sameNow && pendingFor(target) === 0) tags.value = saved;
	emitUpdated(target, { tags: saved });
}

async function submitTag() {
	const next = addTag(tags.value, newTag.value);
	newTag.value = '';
	if (next.length !== tags.value.length) await updateTags(next);
}

/** La nota confirmada de una foto (la del padre si está, si no la del ítem), normalizada. */
function confirmedDescription(item: MediaItem) {
	return normalizeDescription(
		props.items.find((i) => i.id === item.id)?.description ?? item.description ?? null
	);
}

/** El último valor pedido para una foto si hay uno en vuelo; si no, su nota confirmada. */
function requestedDescriptionFor(item: MediaItem) {
	const key = photoKey(item);
	return requestedDescriptions.has(key)
		? (requestedDescriptions.get(key) ?? null)
		: confirmedDescription(item);
}

/**
 * Guarda la descripción al salir del campo. Normaliza antes de comparar, así un
 * blur sin cambios reales —o que sólo agregó o sacó espacios— no escribe el
 * sidecar de nuevo. La comparación es contra el **último valor pedido de esa foto**
 * (no contra el prop, que llega atrasado): si se escribe «nueva», sale el guardado,
 * y antes de que vuelva —incluso tras navegar a otra foto y volver— se restaura
 * «vieja» y se vuelve a salir, ese segundo blur igual guarda «vieja» en vez de
 * saltearlo. Los guardados se encadenan para que lleguen en orden.
 *
 * El eco de un guardado sólo se pinta si no lo superó una edición más nueva de esa
 * foto, y en el campo sólo si se sigue en ella; si no, el estado local no se toca
 * (la grilla igual se actualiza por id). Una nota vacía limpia el campo (`null`).
 */
async function commitDescription() {
	const target = props.currentItem;
	if (!target) return;
	const key = photoKey(target);
	const next = normalizeDescription(description.value);
	if (next === requestedDescriptionFor(target)) return;
	requestedDescriptions.set(key, next);
	const request = descriptionQueue.then(() => saveDescription(target.original_path, next));
	descriptionQueue = request.catch(() => undefined);
	const saved = await request;
	// ¿Otra edición más nueva de ESTA foto reemplazó a la que se estaba guardando?
	const superseded = requestedDescriptions.get(key) !== next;
	if (saved === undefined) {
		// Falló y nada más nuevo lo reemplazó: se vuelve a la nota confirmada (en la
		// comparación siempre, y en el campo sólo si se sigue en esa foto).
		if (!superseded) {
			const confirmed = confirmedDescription(target);
			requestedDescriptions.set(key, confirmed);
			if (isSamePhoto(props.currentItem, target)) description.value = confirmed ?? '';
		}
		return;
	}
	if (!superseded) {
		requestedDescriptions.set(key, saved);
		if (isSamePhoto(props.currentItem, target)) description.value = saved ?? '';
	}
	emitUpdated(target, { description: saved });
}

/** Al salir del campo de descripción (el `TextArea` es `lazy`): toma el valor y guarda. */
function onDescriptionChange(value: string) {
	description.value = value;
	void commitDescription();
}

function starLabel(star: number) {
	return star === 1
		? t('components.lightbox.star')
		: t('components.lightbox.stars').replace('{0}', String(star));
}

// ─── Fecha de captura (solo imágenes) ─────────────────────────────────────────
// Corregir la fecha de una foto suelta, entera o parcial (sólo el año, o el año y
// el mes, para copias escaneadas sin fecha completa). El índice es la fuente de
// verdad; `created_at` sigue siendo la fecha efectiva que agrupa y ordena, y la
// precisión recuerda qué parte es real.

const { saveCaptureDate } = useCaptureDate();
const { monthLong } = useMonthLabels();

const editingDate = ref(false);
const datePrecision = ref<DatePrecision>('full');
const dateYear = ref(new Date().getFullYear());
const dateMonth = ref(1);
const dateDay = ref(1);
const dateHour = ref(0);
const dateMinute = ref(0);
const dateSecond = ref(0);
const writeXmp = ref(false);

const datePrecisionOptions = computed(() => [
	{ value: 'full' as DatePrecision, label: t('components.lightbox.date.precisionFull') },
	{ value: 'month' as DatePrecision, label: t('components.lightbox.date.precisionMonth') },
	{ value: 'year' as DatePrecision, label: t('components.lightbox.date.precisionYear') },
]);

/** Carga los campos del editor desde la foto actual y cierra la edición. */
function syncCaptureDate() {
	editingDate.value = false;
	const item = props.currentItem;
	const fields = item ? parseCreatedAt(item.created_at) : null;
	datePrecision.value = item?.date_precision ?? 'full';
	dateYear.value = fields?.year ?? new Date().getFullYear();
	dateMonth.value = fields?.month ?? 1;
	dateDay.value = fields?.day ?? 1;
	dateHour.value = fields?.hour ?? 0;
	dateMinute.value = fields?.minute ?? 0;
	dateSecond.value = fields?.second ?? 0;
}

syncCaptureDate();

/** Los campos tal como los mandará el backend, según la precisión elegida. */
const captureDateFields = computed<CaptureDateFields>(() => ({
	year: dateYear.value,
	month: datePrecision.value === 'year' ? null : dateMonth.value,
	day: datePrecision.value === 'full' ? dateDay.value : null,
	hour: datePrecision.value === 'full' ? dateHour.value : 0,
	minute: datePrecision.value === 'full' ? dateMinute.value : 0,
	second: datePrecision.value === 'full' ? dateSecond.value : 0,
}));

/** La fecha es guardable: válida como calendario y, si es completa, como hora. */
const canSaveDate = computed(() => {
	const f = captureDateFields.value;
	if (!isValidDate(f.year, f.month, f.day)) return false;
	if (datePrecision.value === 'full' && !isValidTime(f.hour, f.minute, f.second)) return false;
	return true;
});

/** Cómo se lee la fecha actual de la foto, truncada a lo que es real. */
const captureDateLabel = computed(() => {
	const item = props.currentItem;
	const fields = item ? parseCreatedAt(item.created_at) : null;
	if (!fields) return '';
	const precision = item?.date_precision ?? 'full';
	if (precision === 'year') return String(fields.year);
	if (precision === 'month') return `${monthLong(fields.month ?? 1)} ${fields.year}`;
	const date = `${monthLong(fields.month ?? 1)} ${fields.day}, ${fields.year}`;
	const time = `${String(fields.hour).padStart(2, '0')}:${String(fields.minute).padStart(2, '0')}`;
	return `${date} · ${time}`;
});

async function submitCaptureDate() {
	const target = props.currentItem;
	if (!target || !canSaveDate.value) return;
	const fields = captureDateFields.value;
	const saved = await saveCaptureDate(target.original_path, fields, writeXmp.value);
	if (saved === undefined) return;
	// La fecha efectiva nueva y su precisión viajan a la grilla y al visor por un
	// evento propio (la grilla reconsulta); si ya se cambió de foto, igual se
	// actualiza la correcta por id, partiendo de la última versión del padre.
	const base = props.items.find((i) => i.id === target.id) ?? target;
	emit('capture-date-updated', {
		...base,
		created_at: effectiveCreatedAt(fields),
		date_precision: saved,
	});
	if (isSamePhoto(props.currentItem, target)) editingDate.value = false;
}

// ─── Panel de información / EXIF (solo imágenes) ────────────────────────────────
// Los datos de la foto —cámara, exposición, dimensiones, tamaño y ubicación— que
// el panel muestra al desplegarlo. Se piden al backend recién al abrirlo: leen el
// archivo, no el índice, y la ubicación GPS no se consulta —ni se abre ningún
// mapa— hasta que la persona lo pide. Nada de red automática al abrir el visor.

const { loadMetadata } = usePhotoMetadata();

// Si el mini-mapa embebido de la ubicación está permitido (preferencia del
// sistema `gallery.embed_map`, apagada por omisión). Reactiva: si se apaga en
// «Configuración», el mapa desaparece sin reabrir el visor.
const { embedMap } = useEmbeddedMap();

const showInfo = ref(false);
const photoMeta = ref<PhotoMetadata | null>(null);
const loadingInfo = ref(false);

/** Pide los metadatos de la foto actual; descarta la respuesta si ya se cambió. */
async function fetchInfo() {
	const target = props.currentItem;
	if (target?.media_type !== 'image') {
		photoMeta.value = null;
		return;
	}
	loadingInfo.value = true;
	try {
		const meta = await loadMetadata(target.original_path);
		if (isSamePhoto(props.currentItem, target)) photoMeta.value = meta;
	} finally {
		if (isSamePhoto(props.currentItem, target)) loadingInfo.value = false;
	}
}

function toggleInfo() {
	showInfo.value = !showInfo.value;
	if (showInfo.value && !photoMeta.value) void fetchInfo();
}

/** Marca y modelo en una línea, sin el dato si la foto no lo trae. */
const cameraText = computed(() =>
	photoMeta.value ? cameraLabel(photoMeta.value.cameraMake, photoMeta.value.cameraModel) : null
);

/** Exposición, apertura, ISO y distancia focal, unidos con «·», sólo los que hay. */
const exposureText = computed(() => {
	const m = photoMeta.value;
	if (!m) return '';
	return [
		formatExposureTime(m.exposureTime),
		formatAperture(m.fNumber),
		formatIso(m.iso),
		formatFocalLength(m.focalLength),
	]
		.filter(Boolean)
		.join(' · ');
});

const dimensionsText = computed(() =>
	photoMeta.value ? formatDimensions(photoMeta.value.width, photoMeta.value.height) : null
);

// El tamaño: el del archivo que leyó el backend, o —si éste es 0 porque el
// archivo no se pudo abrir— el que ya tiene el índice, que siempre está. Si no
// hay ninguno fiable, no se muestra la fila (mejor que «0 B»).
const sizeText = computed(() => {
	const bytes = photoMeta.value?.fileSize || props.currentItem?.file_size || 0;
	return bytes > 0 ? formatFileSize(bytes) : null;
});

const latitudeText = computed(() => {
	const c = photoMeta.value?.coordinates;
	if (!c) return '';
	return formatCoordinate(
		c.lat,
		t('components.lightbox.info.north'),
		t('components.lightbox.info.south')
	);
});

const longitudeText = computed(() => {
	const c = photoMeta.value?.coordinates;
	if (!c) return '';
	return formatCoordinate(
		c.lon,
		t('components.lightbox.info.east'),
		t('components.lightbox.info.west')
	);
});

/** Si el EXIF trajo algo de cámara/exposición; si no, el panel lo dice. */
const hasCameraInfo = computed(
	() => !!(cameraText.value || photoMeta.value?.lens || exposureText.value)
);

/**
 * Abre la ubicación de la foto en OpenStreetMap, en el navegador del sistema.
 * Es la única salida a la red con la ubicación, y sólo cuando la persona la
 * activa: el visor nunca carga un mapa ni teselas por su cuenta (privacidad).
 */
async function openInMap() {
	const c = photoMeta.value?.coordinates;
	if (!c) return;
	try {
		await shellOpen(openStreetMapUrl(c.lat, c.lon));
	} catch (err) {
		console.error('No se pudo abrir el mapa:', err);
	}
}

// ─── Keyboard & lifecycle ─────────────────────────────────────────────────────

function isEditableTarget(target: EventTarget | null) {
	if (!(target instanceof HTMLElement)) return false;
	return target.tagName === 'INPUT' || target.tagName === 'TEXTAREA' || target.isContentEditable;
}

/**
 * Las teclas que son del visor y no del diálogo.
 *
 * Escape **no** está acá: lo cierra `DialogContent`, que además devuelve el
 * foco a la miniatura de la que se abrió. Atenderlo en los dos lugares no
 * rompía nada visible, pero pedía cerrar dos veces por cada tecla.
 */
function handleKeydown(e: KeyboardEvent) {
	if (!props.isOpen) return;
	// Con el editor abierto, sus atajos y su estado mandan: las teclas del visor
	// (navegar, zoom, culling) se suspenden para no cambiar de foto —lo que
	// desmontaría el editor y perdería los cambios sin guardar— ni marcar por detrás.
	if (isEditing.value) return;
	// Si un control de adentro ya atendió la tecla (el `SegmentedControl` de la
	// precisión hace `preventDefault` en las flechas), no se navega ni se hace zoom
	// encima: así elegir la precisión no cambia de foto y pierde el borrador.
	if (e.defaultPrevented) return;
	// Escribiendo en un campo (las etiquetas) las teclas son del campo: el
	// espacio, las flechas y los signos no navegan, no hacen zoom ni play.
	if (isEditableTarget(e.target)) return;
	switch (e.key) {
		case 'ArrowLeft':
			navigatePrev();
			break;
		case 'ArrowRight':
			navigateNext();
			break;
		case ' ':
			e.preventDefault();
			if (props.currentItem?.media_type === 'video') {
				togglePlay();
			}
			break;
		case '+':
		case '=':
			e.preventDefault();
			if (props.currentItem?.media_type === 'image') {
				scale.value = Math.min(MAX_SCALE, scale.value + ZOOM_STEP * 2);
			}
			break;
		case '-':
			e.preventDefault();
			if (props.currentItem?.media_type === 'image') {
				scale.value = Math.max(MIN_SCALE, scale.value - ZOOM_STEP * 2);
				if (scale.value <= 1) resetZoom();
			}
			break;
	}

	// Teclas de culling: `P`/`X`/`U` marcan y `0`–`5` puntúan la foto abierta. Van
	// después del zoom y la navegación —que no son teclas de culling— y sólo si
	// hay foto. (El `0` ya no resetea el zoom; eso sigue en el doble clic y en `-`.)
	// Con un modificador puesto es un atajo del sistema (Ctrl+X, etc.), no culling:
	// se ignora, igual que en la grilla.
	if (e.ctrlKey || e.metaKey || e.altKey) return;
	const action = cullingActionForKey(e.key);
	if (!action) return;
	const item = props.currentItem;
	if (!item) return;
	e.preventDefault();
	switch (action.kind) {
		case 'pick':
			mark('pick');
			break;
		case 'reject':
			mark('reject');
			break;
		case 'unflag':
			unflag(item.id);
			break;
		case 'rate':
			void setRatingTo(action.value);
			break;
	}
}

// Reset state when item changes
watch(
	() => props.currentItem,
	(item, previous) => {
		syncMetadata(isSamePhoto(item, previous));
		// El borrador de etiqueta se descarta sólo al cambiar de foto, no cuando
		// llega metadata nueva de la misma.
		if (!isSamePhoto(item, previous)) newTag.value = '';
		// La fecha se recarga al cambiar de foto o cuando cambió su fecha guardada
		// (el eco de una corrección). No al llegar sólo puntaje o etiquetas de la
		// misma foto: eso cerraría el editor y descartaría un borrador en curso.
		const dateChanged =
			item?.created_at !== previous?.created_at ||
			(item?.date_precision ?? null) !== (previous?.date_precision ?? null);
		if (!isSamePhoto(item, previous) || dateChanged) syncCaptureDate();
		// Los metadatos del panel son por foto: se descartan al cambiar y, si el
		// panel está abierto, se vuelven a pedir para la nueva.
		if (!isSamePhoto(item, previous)) {
			photoMeta.value = null;
			if (showInfo.value) void fetchInfo();
		}
		resetZoom();
		isPlaying.value = false;
		currentTime.value = 0;
		duration.value = 0;
		videoErrorKey.value = null;
		playPromise = null;
	}
);

watch(
	() => props.isOpen,
	(open) => {
		document.body.style.overflow = open ? 'hidden' : '';
		if (!open) {
			resetZoom();
			// El panel de info se cierra al cerrar el visor: así reabrir una foto
			// nunca muestra el mini-mapa ni pide teselas sin que la persona vuelva a
			// abrir el panel. El visor queda montado entre aperturas —lo reusa la
			// galería—, por eso hay que reponerlo a mano.
			showInfo.value = false;
			if (videoRef.value) videoRef.value.pause();
		}
	}
);

onMounted(() => window.addEventListener('keydown', handleKeydown));
onUnmounted(() => {
	window.removeEventListener('keydown', handleKeydown);
	document.body.style.overflow = '';
	if (controlsTimer) clearTimeout(controlsTimer);
});

// Con la foto abierta el clic derecho ofrece lo mismo que en la grilla: es el
// momento en que se la está mirando y se la quiere copiar o poner de fondo.
// Abrir sobra —ya está abierta— y ordenar la grilla tampoco viene al caso.
const { showMenu } = useGalleryContextMenu();

function handleContextMenu(event: MouseEvent) {
	if (props.currentItem) {
		void showMenu(event, props.currentItem);
	}
}

const videoError = computed(() => (videoErrorKey.value ? t(videoErrorKey.value) : null));

const fileName = computed(() => props.currentItem?.original_path.split('/').pop() ?? '');

/**
 * Cómo se llama el diálogo.
 *
 * No hay `DialogTitle` visible —el nombre del archivo se dibuja en una píldora
 * con su propia forma, y el título de la librería trae la suya—, así que el
 * nombre va por `aria-label`. Sale del mismo `fileName` que se ve, que es lo
 * que evita que uno se quede viejo respecto del otro.
 */
const dialogLabel = computed(() => t('components.lightbox.label').replace('{0}', fileName.value));
/**
 * La fuente de la imagen o el video a tamaño completo.
 *
 * Para las imágenes cuyo formato WebKitGTK no decodifica (HEIC/AVIF/RAW) cae a
 * la miniatura ya decodificada por el backend en vez del original crudo, que se
 * vería roto; el resto usa el original. Lo decide {@link fullViewPath}.
 */
// ─── Edición no destructiva ─────────────────────────────────────────────────────

/** El editor está abierto sobre esta foto. */
const isEditing = ref(false);
/**
 * La vista previa de la foto **con las ediciones aplicadas**, renderizada por el
 * backend (data URI). `null` cuando la foto no tiene ediciones: se muestra el
 * original directo. Así el visor refleja el recorte, la rotación y los ajustes sin
 * tocar el archivo.
 */
const editedPreview = ref<string | null>(null);
/**
 * Sello que crece en cada `refreshEditedPreview`: un render que vuelve después de
 * que empezó otro refresco ya no corresponde y se descarta.
 */
let previewToken = 0;

/**
 * La fuente de la imagen o el video a tamaño completo.
 *
 * Si la foto tiene ediciones, se muestra la vista previa renderizada; si no, el
 * original. Para las imágenes cuyo formato WebKitGTK no decodifica
 * (HEIC/AVIF/RAW) cae a la miniatura ya decodificada por el backend en vez del
 * original crudo, que se vería roto; lo decide {@link fullViewPath}.
 */
const mediaSrc = computed(() => {
	if (editedPreview.value) return editedPreview.value;
	return props.currentItem ? convertFileSrc(fullViewPath(props.currentItem)) : '';
});

/** La fuente del original sin editar, para el lienzo del editor. */
const editorSrc = computed(() =>
	props.currentItem ? convertFileSrc(fullViewPath(props.currentItem)) : ''
);

/**
 * Recalcula la vista previa editada de la foto actual: si tiene ediciones, pide al
 * backend que la renderice; si no, muestra el original. Descarta el resultado si
 * mientras tanto se cambió de foto (evita que la preview de una foto pise a otra).
 */
async function refreshEditedPreview(): Promise<void> {
	// Cada refresco toma un sello nuevo; un render anterior que vuelve tarde ya no
	// corresponde y se descarta, aunque sea de la misma foto (p. ej. tras un reset
	// que salió por identidad, el render viejo con la rotación no debe reaparecer).
	const token = ++previewToken;
	editedPreview.value = null;
	const item = props.currentItem;
	if (!item) return;
	if (item.media_type !== 'image') return;
	const path = item.original_path;
	try {
		const edits = await invoke<EditSettings>('get_edits', { path });
		if (token !== previewToken) return;
		if (isIdentity(edits)) return;
		const dataUrl = await invoke<string>('render_edited_preview', { path, maxEdge: 2560 });
		if (token === previewToken && props.currentItem?.original_path === path) {
			editedPreview.value = dataUrl;
		}
	} catch {
		// Si falla el render, se muestra el original: la edición no bloquea el visor.
	}
}

function openEditor() {
	isEditing.value = true;
}

function closeEditor() {
	isEditing.value = false;
}

/** Tras guardar en el editor: cerrar y refrescar lo que muestra el visor. */
function onEditorSaved() {
	isEditing.value = false;
	// `refreshEditedPreview` atrapa sus propios errores; se descarta la promesa.
	void refreshEditedPreview();
}

// Al cambiar de foto: cerrar el editor y recalcular su vista previa editada.
watch(
	() => props.currentItem?.id,
	() => {
		isEditing.value = false;
		void refreshEditedPreview();
	},
	{ immediate: true }
);
</script>

<template>
  <Dialog :open="isOpen && currentItem !== null" @update:open="emit('close')">
    <!-- El fondo es el de la ventana, opaco: el velo translúcido con desenfoque
         dejaba ver la grilla borrosa detrás de la foto, y en una superficie de
         capa el desenfoque cuesta y no muestra nada (decisión 8). -->
    <DialogContent size="full" :ariaLabel="dialogLabel" class="bg-ui-bg">
      <div
        v-if="currentItem"
        class="relative flex h-full w-full items-center justify-center"
        @mousemove="currentItem.media_type === 'video' ? resetControlsTimer() : undefined"
        @contextmenu="handleContextMenu"
      >
        <!-- ── Backdrop click to close ── -->
        <div class="absolute inset-0" @click.self="emit('close')" />

        <!-- ── Close button ──
             Los controles sobre la imagen van con la variante `overlay` de la
             librería: el velo `ui-overlay` sostiene el texto y el icono a 4,5:1
             sea cual sea la foto de abajo, y la sombra `surface-s` los despega
             del fondo cuando caen fuera de la foto. Eran blanco y negro escritos
             a mano, con siete SVG propios; los iconos ahora son los del tema. -->
        <ActionButton
          class="absolute right-4 top-4 z-10"
          variant="overlay"
          custom-class="shadow-surface-s"
          icon="window-close"
          label=""
          :icon-alt="t('components.lightbox.close')"
          @click="emit('close')"
        />

        <!-- ── Editor no destructivo ──
             Capa encima del visor; al guardar refresca la vista previa editada. -->
        <ImageEditor
          v-if="isEditing && currentItem.media_type === 'image'"
          :path="currentItem.original_path"
          :image-src="editorSrc"
          @close="closeEditor"
          @saved="onEditorSaved"
        />

        <!-- ── Contador y nombre del archivo ──
             Iban los dos en `left-4 top-4`, uno encima del otro: con una foto
             abierta el nombre tapaba el contador entero. Ahora van en fila. -->
        <div
          class="absolute left-4 top-4 z-10 flex min-w-0 items-center gap-2"
          :class="currentItem.media_type === 'image' ? 'right-28' : 'right-16'"
        >
          <span v-if="items.length > 1" class="flex shrink-0" data-counter>
            <Badge variant="overlay" size="md" class="tabular-nums shadow-surface-s">
              {{ currentIndex + 1 }} / {{ items.length }}
            </Badge>
          </span>
          <span
            v-if="currentItem.media_type === 'image'"
            class="flex min-w-0 max-w-xs"
            :title="currentItem.original_path"
            data-file-name
          >
            <Badge variant="overlay" size="md" class="shadow-surface-s">
              <span class="block truncate">{{ fileName }}</span>
            </Badge>
          </span>
        </div>

        <!-- ── Prev button ── -->
        <ActionButton
          v-if="hasPrev"
          class="absolute left-3 z-10"
          variant="overlay"
          custom-class="shadow-surface-s"
          size="lg"
          icon="go-previous"
          label=""
          :icon-alt="t('components.lightbox.prev')"
          @click="navigatePrev"
        />

        <!-- ── Next button ── -->
        <ActionButton
          v-if="hasNext"
          class="absolute right-3 z-10"
          variant="overlay"
          custom-class="shadow-surface-s"
          size="lg"
          icon="go-next"
          label=""
          :icon-alt="t('components.lightbox.next')"
          @click="navigateNext"
        />

        <!-- ── Editar (sólo imágenes) ──
             Abre el editor no destructivo encima del visor. Va al final de la
             superposición, después de navegar, para que el orden del DOM deje a
             cerrar, anterior y siguiente primero. -->
        <ActionButton
          v-if="currentItem.media_type === 'image'"
          class="absolute right-16 top-4 z-10"
          variant="overlay"
          custom-class="shadow-surface-s"
          icon="tool-crop"
          label=""
          :icon-alt="t('components.editor.title')"
          @click="openEditor"
        />

        <!-- ════════════════════════════════════════════════════════════════════
             IMAGE VIEWER
        ═════════════════════════════════════════════════════════════════════ -->
        <div
          v-if="currentItem.media_type === 'image'"
          class="relative flex h-full w-full items-center justify-center overflow-auto"
          @wheel.prevent="onWheel"
          @mousedown="onMouseDown"
          @mousemove="onMouseMove"
          @mouseup="onMouseUp"
          @mouseleave="onMouseUp"
          @dblclick="resetZoom"
        >
          <img
            :src="mediaSrc"
            :alt="fileName"
            :style="{ transform: imageTransform, cursor: imageCursor, userSelect: 'none' }"
            class="max-h-[90vh] max-w-[90vw] rounded-corner-m object-contain shadow-surface-xl transition-transform duration-100 will-change-transform"
            draggable="false"
          />

          <!-- Zoom indicator -->
          <Transition name="fade">
            <Badge
              v-if="scale !== 1"
              variant="overlay"
              size="md"
              class="absolute bottom-20 right-4 font-mono shadow-surface-s"
            >
              {{ Math.round(scale * 100) }}%
            </Badge>
          </Transition>

          <!-- Zoom hint -->
          <Badge
            variant="overlay"
            size="md"
            class="absolute bottom-4 left-1/2 max-w-[calc(100%-2rem)] -translate-x-1/2 select-none text-center shadow-surface-s"
          >
            {{ t('components.lightbox.zoomHint') }}
          </Badge>
        </div>

        <!-- ── Puntaje y etiquetas (solo imágenes) ──
             Abajo a la izquierda, sobre el velo `overlay` como el resto de los
             controles. La estrella llena toma el acento del sistema. -->
        <div
          v-if="currentItem.media_type === 'image'"
          class="absolute bottom-4 left-4 z-10 flex max-h-[80vh] min-w-0 max-w-sm flex-col gap-2 overflow-y-auto rounded-corner-m border border-ui-line bg-ui-overlay p-2 shadow-surface-s"
          data-metadata-panel
        >
          <div class="flex items-center gap-1" role="group" :aria-label="t('components.lightbox.rating')">
            <ActionButton
              v-for="star in MAX_RATING"
              :key="star"
              variant="ghost"
              size="sm"
              icon-type="symbol"
              :icon="star <= (rating ?? 0) ? 'starred' : 'non-starred'"
              :custom-class="star <= (rating ?? 0) ? 'text-primary' : 'text-tx-muted'"
              label=""
              :icon-alt="starLabel(star)"
              :title="star === rating ? t('components.lightbox.clearRating') : starLabel(star)"
              :pressed="star <= (rating ?? 0)"
              @click="rate(star)"
            />
          </div>
          <!-- Marca de culling: elegida (P) / rechazada (X). Apretar la que ya
               está la quita (como la tecla). El color sale del esquema. -->
          <div class="flex items-center gap-1" role="group" :aria-label="t('components.lightbox.cull.label')">
            <ActionButton
              variant="ghost"
              size="sm"
              icon-type="symbol"
              icon="object-select"
              :custom-class="currentMark === 'pick' ? 'text-status-success' : 'text-tx-muted'"
              label=""
              :icon-alt="t('components.lightbox.cull.pick')"
              :title="t('components.lightbox.cull.pick')"
              :pressed="currentMark === 'pick'"
              @click="mark('pick')"
            />
            <ActionButton
              variant="ghost"
              size="sm"
              icon-type="symbol"
              icon="edit-delete"
              :custom-class="currentMark === 'reject' ? 'text-status-error' : 'text-tx-muted'"
              label=""
              :icon-alt="t('components.lightbox.cull.reject')"
              :title="t('components.lightbox.cull.reject')"
              :pressed="currentMark === 'reject'"
              @click="mark('reject')"
            />
          </div>
          <div class="flex min-w-0 flex-wrap items-center gap-1" :aria-label="t('components.lightbox.tagLabel')">
            <Chip
              v-for="tag in tags"
              :key="tag"
              :label="tag"
              icon="window-close"
              interactive
              :title="t('components.lightbox.removeTag').replace('{0}', tag)"
              @click="updateTags(removeTag(tags, tag))"
            />
            <TextInput
              v-model="newTag"
              class="min-w-32 flex-1"
              :aria-label="t('components.lightbox.tagLabel')"
              :placeholder="t('components.lightbox.tagPlaceholder')"
              @keydown.enter.prevent="submitTag"
            />
          </div>

          <!-- ── Descripción / nota ──
               Nota libre por foto, guardada en `dc:description` del sidecar XMP.
               El `TextArea` es `lazy`: avisa al salir del campo, no en cada tecla,
               así cada edición es un solo guardado. -->
          <div class="flex flex-col gap-1 border-t border-ui-line pt-2" data-description>
            <TextArea
              :model-value="description"
              :rows="2"
              lazy
              :maxlength="2000"
              :aria-label="t('components.lightbox.descriptionLabel')"
              :placeholder="t('components.lightbox.descriptionPlaceholder')"
              @update:model-value="onDescriptionChange"
            />
          </div>

          <!-- ── Fecha de captura ──
               Cerrada muestra la fecha tal cual es (sólo el año, el año y el mes,
               o completa); abierta deja corregirla y elegir hasta dónde es real. -->
          <div class="flex flex-col gap-2 border-t border-ui-line pt-2" data-capture-date>
            <div v-if="!editingDate" class="flex items-center gap-2">
              <span class="min-w-0 flex-1 truncate text-label-m text-tx-muted">
                {{ captureDateLabel }}
              </span>
              <ActionButton
                variant="ghost"
                size="sm"
                icon="document-edit"
                :label="t('components.lightbox.date.edit')"
                @click="editingDate = true"
              />
            </div>

            <template v-else>
              <SegmentedControl
                :model-value="datePrecision"
                :options="datePrecisionOptions"
                :label="t('components.lightbox.date.precisionLabel')"
                @update:model-value="(value) => { if (value) datePrecision = value; }"
              />
              <!-- Cada número lleva su nombre accesible en el propio `NumberField`
                   (`aria-label`); el texto de arriba es la leyenda visible. No se
                   usa `<label>` porque no envuelve un control nativo, sólo el
                   componente. -->
              <div class="flex flex-wrap items-end gap-2">
                <div class="flex flex-col gap-1 text-label-s text-tx-muted">
                  <span>{{ t('components.lightbox.date.year') }}</span>
                  <NumberField
                    v-model="dateYear"
                    class="w-20"
                    :min="1"
                    :max="9999"
                    :aria-label="t('components.lightbox.date.year')"
                  />
                </div>
                <div
                  v-if="datePrecision !== 'year'"
                  class="flex flex-col gap-1 text-label-s text-tx-muted"
                >
                  <span>{{ t('components.lightbox.date.month') }}</span>
                  <NumberField
                    v-model="dateMonth"
                    class="w-16"
                    :min="1"
                    :max="12"
                    :aria-label="t('components.lightbox.date.month')"
                  />
                </div>
                <div
                  v-if="datePrecision === 'full'"
                  class="flex flex-col gap-1 text-label-s text-tx-muted"
                >
                  <span>{{ t('components.lightbox.date.day') }}</span>
                  <NumberField
                    v-model="dateDay"
                    class="w-16"
                    :min="1"
                    :max="31"
                    :aria-label="t('components.lightbox.date.day')"
                  />
                </div>
              </div>
              <div v-if="datePrecision === 'full'" class="flex flex-wrap items-end gap-2">
                <div class="flex flex-col gap-1 text-label-s text-tx-muted">
                  <span>{{ t('components.lightbox.date.hour') }}</span>
                  <NumberField
                    v-model="dateHour"
                    class="w-16"
                    :min="0"
                    :max="23"
                    :aria-label="t('components.lightbox.date.hour')"
                  />
                </div>
                <div class="flex flex-col gap-1 text-label-s text-tx-muted">
                  <span>{{ t('components.lightbox.date.minute') }}</span>
                  <NumberField
                    v-model="dateMinute"
                    class="w-16"
                    :min="0"
                    :max="59"
                    :aria-label="t('components.lightbox.date.minute')"
                  />
                </div>
                <div class="flex flex-col gap-1 text-label-s text-tx-muted">
                  <span>{{ t('components.lightbox.date.second') }}</span>
                  <NumberField
                    v-model="dateSecond"
                    class="w-16"
                    :min="0"
                    :max="59"
                    :aria-label="t('components.lightbox.date.second')"
                  />
                </div>
              </div>
              <Checkbox v-model="writeXmp" :label="t('components.lightbox.date.writeXmp')" />
              <div class="flex items-center justify-end gap-2">
                <ActionButton
                  variant="ghost"
                  size="sm"
                  :label="t('components.lightbox.date.cancel')"
                  @click="syncCaptureDate"
                />
                <ActionButton
                  variant="primary"
                  size="sm"
                  :label="t('components.lightbox.date.save')"
                  :disabled="!canSaveDate"
                  @click="submitCaptureDate"
                />
              </div>
            </template>
          </div>

          <!-- ── Información / EXIF ──
               Desplegable: los datos de la foto —cámara, exposición,
               dimensiones, tamaño y ubicación— se piden al backend recién al
               abrirlo, no al abrir el visor. La ubicación muestra las
               coordenadas y un enlace que la persona activa; el visor nunca
               carga un mapa ni sale a la red por su cuenta (privacidad). -->
          <div class="flex flex-col gap-2 border-t border-ui-line pt-2" data-info-panel>
            <ActionButton
              variant="ghost"
              size="sm"
              icon="dialog-information"
              :label="t('components.lightbox.info.toggle')"
              :aria-expanded="showInfo"
              @click="toggleInfo"
            />

            <dl v-if="showInfo" class="m-0 flex flex-col gap-1 text-label-s">
              <div v-if="cameraText" class="flex min-w-0 flex-col">
                <dt class="text-tx-muted">{{ t('components.lightbox.info.camera') }}</dt>
                <dd class="m-0 min-w-0 break-words text-tx-main">{{ cameraText }}</dd>
              </div>
              <div v-if="photoMeta?.lens" class="flex min-w-0 flex-col">
                <dt class="text-tx-muted">{{ t('components.lightbox.info.lens') }}</dt>
                <dd class="m-0 min-w-0 break-words text-tx-main">{{ photoMeta.lens }}</dd>
              </div>
              <div v-if="exposureText" class="flex min-w-0 flex-col">
                <dt class="text-tx-muted">{{ t('components.lightbox.info.exposure') }}</dt>
                <dd class="m-0 min-w-0 break-words text-tx-main">{{ exposureText }}</dd>
              </div>
              <div v-if="dimensionsText" class="flex min-w-0 flex-col">
                <dt class="text-tx-muted">{{ t('components.lightbox.info.dimensions') }}</dt>
                <dd class="m-0 min-w-0 text-tx-main">{{ dimensionsText }}</dd>
              </div>
              <div v-if="sizeText" class="flex min-w-0 flex-col">
                <dt class="text-tx-muted">{{ t('components.lightbox.info.size') }}</dt>
                <dd class="m-0 min-w-0 text-tx-main">{{ sizeText }}</dd>
              </div>

              <!-- ── Ubicación GPS ──
                   Las coordenadas se muestran siempre que las haya; abrir el
                   mapa es una acción explícita de la persona. El mini-mapa
                   embebido sólo aparece si la preferencia del sistema está
                   encendida (`embedMap`): recién ahí se piden teselas a la red
                   (vasak-gallery#98, follow-up de #86). -->
              <div v-if="photoMeta?.coordinates" class="flex min-w-0 flex-col gap-1">
                <dt class="text-tx-muted">{{ t('components.lightbox.info.location') }}</dt>
                <dd class="m-0 flex min-w-0 flex-col gap-1">
                  <!-- `key` por coordenada: si se cambia de foto sin desmontar el
                       panel, el mini-mapa se rehace centrado en la foto nueva en
                       vez de quedarse con la anterior. -->
                  <LocationMiniMap
                    v-if="embedMap"
                    :key="`${photoMeta.coordinates.lat},${photoMeta.coordinates.lon}`"
                    :lat="photoMeta.coordinates.lat"
                    :lon="photoMeta.coordinates.lon"
                  />
                  <span class="font-mono text-tx-main">{{ latitudeText }}</span>
                  <span class="font-mono text-tx-main">{{ longitudeText }}</span>
                  <ActionButton
                    class="self-start"
                    variant="ghost"
                    size="sm"
                    icon="mark-location"
                    :label="t('components.lightbox.info.openMap')"
                    @click="openInMap"
                  />
                </dd>
              </div>

              <p v-if="!loadingInfo && !hasCameraInfo && !dimensionsText && !photoMeta?.coordinates" class="m-0 text-tx-muted">
                {{ t('components.lightbox.info.empty') }}
              </p>
            </dl>
          </div>
        </div>

        <!-- ════════════════════════════════════════════════════════════════════
             VIDEO PLAYER
        ═════════════════════════════════════════════════════════════════════ -->
        <div
          v-else-if="currentItem.media_type === 'video'"
          class="relative flex h-full w-full flex-col items-center justify-center"
          @mousemove="resetControlsTimer"
          @click.self="togglePlay"
        >
          <!-- Video element (sin controles nativos) -->
          <video
            ref="videoRef"
            :src="mediaSrc"
            class="max-h-[calc(100vh-100px)] max-w-[90vw] rounded-corner-m object-contain shadow-surface-xl"
            autoplay
            muted
            @timeupdate="onTimeUpdate"
            @loadedmetadata="onLoadedMetadata"
            @play="onVideoPlay"
            @pause="onVideoPause"
            @error="onVideoError"
          />

          <!-- ── Descripción / nota (también en video) ──
               La misma nota libre que las imágenes, guardada en `dc:description`
               del sidecar; el estado y el guardado son los mismos (agnósticos al
               tipo). Va arriba a la izquierda para no pelearse con los controles
               de abajo; con el `TextArea` enfocado el teclado es del campo (ver
               `isEditableTarget`), así el espacio escribe en vez de pausar. -->
          <div
            class="absolute left-4 top-16 z-10 flex min-w-0 max-w-sm flex-col gap-1 rounded-corner-m border border-ui-line bg-ui-overlay p-2 shadow-surface-s"
            data-description
          >
            <TextArea
              :model-value="description"
              :rows="2"
              lazy
              :maxlength="2000"
              :aria-label="t('components.lightbox.descriptionLabel')"
              :placeholder="t('components.lightbox.descriptionPlaceholder')"
              @update:model-value="onDescriptionChange"
            />
          </div>

          <!-- Error state: el vacío de la librería, con el icono del tema donde
               había un 🎬 escrito. -->
          <div
            v-if="videoError"
            class="absolute inset-0 flex items-center justify-center p-4"
          >
            <div class="flex min-w-0 max-w-sm flex-col items-center rounded-corner-l border border-ui-line bg-ui-float shadow-surface-l">
              <EmptyState
                size="sm"
                icon="video-x-generic"
                :title="t('components.lightbox.videoUnsupported')"
                :note="videoError"
              >
                <p class="max-w-full break-all font-mono text-xs text-tx-muted">{{ fileName }}</p>
                <ActionButton :label="t('components.lightbox.openWithSystem')" @click="openWithSystem" />
              </EmptyState>
            </div>
          </div>

          <!-- ── Custom controls overlay ── -->
          <Transition name="controls">
            <div
              v-show="showControls"
              class="absolute bottom-0 left-0 right-0 flex flex-col gap-2 rounded-b-corner-m bg-linear-to-t from-ui-overlay via-ui-overlay to-transparent px-4 pb-4 pt-10"
            >
              <!-- Progress bar: la de la librería, que no se pelea con la
                   posición que llega mientras se arrastra. -->
              <SeekBar
                class="font-mono"
                :position="currentTime"
                :duration="duration"
                :step="0.1"
                :label="t('components.lightbox.seek')"
                @seek="seekTo"
              />

              <!-- Buttons row -->
              <div class="flex min-w-0 items-center gap-2">
                <!-- Play/Pause -->
                <ActionButton
                  variant="overlay"
                  custom-class="shadow-surface-s"
                  :icon="isPlaying ? 'media-playback-pause' : 'media-playback-start'"
                  label=""
                  :icon-alt="isPlaying ? t('components.lightbox.pause') : t('components.lightbox.play')"
                  @click="togglePlay"
                />

                <!-- Mute -->
                <ActionButton
                  variant="overlay"
                  custom-class="shadow-surface-s"
                  :icon="isMuted ? 'audio-volume-muted' : 'audio-volume-high'"
                  label=""
                  :icon-alt="isMuted ? t('components.lightbox.unmute') : t('components.lightbox.mute')"
                  @click="toggleMute"
                />

                <!-- Volume slider -->
                <Slider
                  class="w-20 shrink-0"
                  :model-value="volume"
                  :min="0"
                  :max="1"
                  :step="0.05"
                  :label="t('components.lightbox.volume')"
                  :value-text="volumeText"
                  @update:model-value="setVolume"
                />

                <!-- Spacer -->
                <div class="flex-1" />

                <!-- File name -->
                <p class="min-w-0 max-w-xs truncate text-xs text-tx-muted">{{ fileName }}</p>
              </div>
            </div>
          </Transition>
        </div>

      </div>
    </DialogContent>
  </Dialog>
</template>

<style scoped>
/* La entrada y la salida del visor entero las hace `DialogContent`, que ya
   funde el velo: dos transiciones encima de lo mismo se peleaban el `opacity`. */

/* ── Controls fade ── */
.controls-enter-active,
.controls-leave-active {
  transition: opacity 0.3s ease;
}
.controls-enter-from,
.controls-leave-to {
  opacity: 0;
}

/* ── Zoom indicator fade ── */
.fade-enter-active,
.fade-leave-active {
  transition: opacity 0.2s ease;
}
.fade-enter-from,
.fade-leave-to {
  opacity: 0;
}
</style>
