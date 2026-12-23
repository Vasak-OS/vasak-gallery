import { useConfigStore } from '@vasakgroup/plugin-config-manager';
import { type ComputedRef, computed } from 'vue';
import { readEmbedMap } from '@/tools/gallery-config';

/**
 * Si el visor puede mostrar el mini-mapa embebido de la ubicación.
 *
 * Lee la preferencia del sistema (`gallery.embed_map`) del mismo store que el
 * layout ya carga al arrancar y recarga cuando el archivo cambia (`config-changed`):
 * por eso basta un `computed`, sin otra lectura ni otro oyente. Si quien usa el
 * sistema apaga el interruptor en «Configuración», el valor se vuelve `false` en
 * vivo y el mapa desaparece sin reabrir la galería.
 *
 * Apagado por omisión (lo decide `readEmbedMap`): el visor nunca pide teselas —ni
 * saca la ubicación de la foto a la red— hasta que la persona lo elige.
 */
export function useEmbeddedMap(): { embedMap: ComputedRef<boolean> } {
	const configStore = useConfigStore();
	const embedMap = computed(() => readEmbedMap(configStore.config));
	return { embedMap };
}
