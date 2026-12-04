import type { Messages } from './en.ts';

/**
 * Spanish UI catalog. `satisfies Messages` makes a missing or extra key a
 * compile error, so this file cannot drift from `en.ts`.
 *
 * Copy is neutral, clear Spanish. The wire values the API exchanges (`owner`,
 * `manager`, statuses, payment means) are never translated here: only the label
 * a human reads is. Prose quality is reviewed by a human, not by a test.
 */
export const es = {
	common: {
		save: 'Guardar cambios',
		cancel: 'Cancelar',
		close: 'Cerrar',
		create: 'Crear',
		edit: 'Editar',
		delete: 'Eliminar',
		confirm: 'Confirmar',
		search: 'Buscar',
		clear: 'Limpiar',
		optional: 'Opcional',
		unchangedWhenEmpty: 'Sin cambios si está vacío',
		none: '—',
		loading: 'Cargando…',
		actions: 'Acciones',
		yes: 'Sí',
		no: 'No'
	}
} satisfies Messages;
