/**
 * Qué imagen mostrar a tamaño completo según el formato.
 *
 * Desde #61 el indexador genera miniatura de HEIF/HEIC, AVIF y los RAW de
 * cámara (DNG, CR2, NEF, ARW), pero WebKitGTK —el motor que dibuja la ventana—
 * no sabe decodificar ninguno de esos formatos. Si el lightbox le pasa el
 * original crudo a un `<img>`, se ve la imagen rota aunque el indexado y la
 * miniatura anden bien. Para esos formatos la vista a tamaño completo cae a la
 * versión ya decodificada por el backend (la miniatura), que no se ve rota
 * (decisión 2: lo no soportado se muestra, nunca roto). El resto de los
 * formatos que WebKit sí dibuja —JPEG, PNG, WebP, GIF…— siguen usando el
 * original a tamaño completo.
 *
 * Este módulo existe aparte del componente para poder probarlo sin montar el
 * lightbox entero.
 */
import type { MediaItem } from '@/types/gallery';

/**
 * Extensiones de imagen que WebKitGTK no decodifica nativamente y que el
 * indexador sí resuelve a una miniatura (los formatos que sumó #61).
 *
 * En minúscula y sin el punto: se comparan contra {@link fileExtension}.
 */
const NON_RENDERABLE_IMAGE_EXTENSIONS: ReadonlySet<string> = new Set([
	'heic',
	'heif',
	'avif',
	'dng',
	'cr2',
	'nef',
	'arw',
]);

/**
 * La extensión de una ruta, en minúscula y sin el punto; vacía si no tiene
 * (una ruta sin punto, o un archivo oculto como `.bashrc`). Sólo mira el último
 * tramo para no confundir un punto de una carpeta con el de la extensión.
 */
export function fileExtension(path: string): string {
	const name = path.split('/').pop() ?? '';
	const dot = name.lastIndexOf('.');
	return dot > 0 ? name.slice(dot + 1).toLowerCase() : '';
}

/**
 * `true` si WebKitGTK no sabe dibujar el formato de esta imagen y hay que usar
 * la versión decodificada por el backend en su lugar.
 *
 * Sólo mira las imágenes: un video nunca cae a la miniatura, lo reproduce el
 * elemento `<video>` con su propio original.
 */
export function needsDecodedPreview(item: MediaItem): boolean {
	return (
		item.media_type === 'image' &&
		NON_RENDERABLE_IMAGE_EXTENSIONS.has(fileExtension(item.original_path))
	);
}

/**
 * La ruta en disco para la vista a tamaño completo: el original, salvo que
 * WebKit no lo renderice, en cuyo caso la miniatura ya decodificada.
 */
export function fullViewPath(item: MediaItem): string {
	return needsDecodedPreview(item) ? item.thumbnail_path : item.original_path;
}
