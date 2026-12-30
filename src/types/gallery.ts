export type MediaType = 'image' | 'video';
export type FilterType = 'all' | 'image' | 'video';
/** Orden de la grilla: lo último que entró primero, o al revés. */
export type SortOrder = 'newest' | 'oldest';

/**
 * Cuánto de la fecha de captura es real.
 *
 * `null`/ausente: la derivó el escaneo (del EXIF o del `mtime`) y no está
 * fijada; un reescaneo puede volver a calcularla. `'full'`/`'month'`/`'year'`:
 * la corrigió una persona y quedó fijada, con esa precisión —una copia escaneada
 * puede tener sólo el año o el año y el mes reales—. `created_at` sigue siendo la
 * fecha efectiva que ordena y agrupa; la precisión sólo dice qué parte es cierta.
 */
export type DatePrecision = 'full' | 'month' | 'year';

export interface MediaItem {
	id: number;
	original_path: string;
	thumbnail_path: string;
	media_type: MediaType;
	created_at: string;
	file_size: number;
	/** 0–5, o `null`/ausente si no tiene puntaje. */
	rating?: number | null;
	/** Etiquetas; ausente si el índice recién migrado no las trae. */
	tags?: string[];
	/**
	 * La descripción o nota libre (de `dc:description` en el sidecar XMP);
	 * `null`/ausente si la imagen no tiene nota.
	 */
	description?: string | null;
	/**
	 * Qué parte de `created_at` es real, o `null`/ausente si la derivó el escaneo
	 * y no está fijada. Ver {@link DatePrecision}.
	 */
	date_precision?: DatePrecision | null;
}

/**
 * Un recorte, en fracciones (0..1) del lienzo ya rotado: `left`/`top` son la
 * esquina superior izquierda y `right`/`bottom` la inferior derecha, con
 * `left < right` y `top < bottom`. Es el mismo contrato que el backend
 * (`CropRect` en `edits.rs`).
 */
export interface CropRect {
	left: number;
	top: number;
	right: number;
	bottom: number;
}

/**
 * Los parámetros de edición no destructiva de una foto, tal como viajan entre el
 * front y el backend (comandos `get_edits`/`set_edits`). Todos los valores neutros
 * equivalen a «sin editar»: se muestra y se exporta el original tal cual.
 *
 * `rotation` es un múltiplo de 90° en sentido horario; `straighten` el ángulo fino
 * de enderezado en grados; `crop` el recorte (o `null`); `brightness`, `contrast`
 * y `saturation` son factores con `1` neutro, con la semántica de los filtros CSS
 * homónimos (así la vista previa del editor y el render coinciden).
 */
export interface EditSettings {
	rotation: number;
	straighten: number;
	crop: CropRect | null;
	brightness: number;
	contrast: number;
	saturation: number;
	/** Auto-exposición (interruptor). La corrección la calcula el backend. */
	autoExposure: boolean;
	/** Auto-color / niveles automáticos (interruptor). */
	autoColor: boolean;
	/** Balance de blancos automático, mundo-gris (interruptor). */
	whiteBalance: boolean;
}

export interface MediaItemWithLoading extends MediaItem {
	isLoaded?: boolean;
	isError?: boolean;
}

export interface LightboxProps {
	isOpen: boolean;
	currentItem: MediaItem | null;
	items: MediaItem[];
}

export interface LightboxState {
	isOpen: boolean;
	currentItem: MediaItem | null;
	items: MediaItem[];
}

export interface TimelineEntry {
	key: string;
	year: number;
	month: number;
	count: number;
}

/**
 * Un álbum —una colección manual de fotos y videos— tal como lo devuelve el
 * backend: su `id`, su `name` y cuántos ítems tiene (`item_count`), para pintar
 * la lista sin una consulta por álbum.
 */
export interface Album {
	id: number;
	name: string;
	item_count: number;
}
