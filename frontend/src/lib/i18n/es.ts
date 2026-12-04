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
	},
	nav: {
		main: 'Navegación principal',
		brand: 'Tienda',
		brandSubtitle: 'Administración',
		expand: 'Expandir',
		collapse: 'Contraer',
		expandMenu: 'Expandir menú',
		collapseMenu: 'Contraer menú',
		account: 'Cuenta',
		changePassword: 'Cambiar contraseña',
		signOut: 'Cerrar sesión',
		groups: {
			operations: 'Operaciones',
			catalog: 'Catálogo',
			settings: 'Configuración',
			system: 'Sistema'
		},
		items: {
			sale: 'Venta',
			sales: 'Ventas',
			purchases: 'Compras',
			products: 'Productos',
			customers: 'Clientes',
			suppliers: 'Proveedores',
			receivables: 'A cobrar',
			payables: 'A pagar',
			movements: 'Movimientos',
			payments: 'Cobros y pagos',
			users: 'Usuarios'
		}
	},
	theme: {
		light: 'Claro',
		dark: 'Oscuro',
		toLight: 'Cambiar a tema claro',
		toDark: 'Cambiar a tema oscuro'
	},
	locale: {
		en: 'inglés',
		es: 'español',
		switchTo: 'Cambiar a {language}'
	},
	password: {
		title: 'Cambiar contraseña',
		description: 'Tu sesión actual sigue abierta. Las demás sesiones se cierran.',
		current: 'Contraseña actual',
		next: 'Contraseña nueva',
		submit: 'Cambiar contraseña',
		saving: 'Cambiando…',
		done: 'Listo',
		success: 'Contraseña cambiada. Esta sesión sigue abierta; las demás se cerraron.',
		errorNetwork: 'No se pudo cambiar la contraseña. Revisá la conexión e intentá de nuevo.',
		errorUnauthorized: 'La contraseña actual es incorrecta.',
		errorValidation: 'La contraseña nueva no cumple los requisitos.',
		errorGeneric: 'No se pudo cambiar la contraseña. Intentá de nuevo.'
	}
} satisfies Messages;
