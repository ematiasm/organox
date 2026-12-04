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
	errors: {
		unauthorized: 'Tu sesión terminó. Vuelve a iniciar sesión.',
		forbidden: 'No tienes permiso para hacer eso.',
		notFound: 'Ese registro ya no existe.',
		rateLimited: 'Demasiados intentos. Espera unos minutos.',
		rateLimitedWithWait_one: 'Demasiados intentos. Intenta de nuevo en {count} segundo.',
		rateLimitedWithWait_other: 'Demasiados intentos. Intenta de nuevo en {count} segundos.',
		server: 'El servidor no pudo completar la solicitud. Intenta de nuevo.',
		request: 'La solicitud falló. Intenta de nuevo.',
		network: 'No se pudo conectar con el servidor.'
	},
	login: {
		title: 'Administración',
		subtitle: 'Inicia sesión con tu cuenta.',
		email: 'Correo electrónico',
		password: 'Contraseña',
		submit: 'Iniciar sesión',
		submitting: 'Iniciando sesión…',
		failed: 'No se pudo iniciar sesión.'
	},
	setup: {
		title: 'Configuración inicial',
		subtitle: 'Crea la primera cuenta de propietario para empezar a usar la aplicación.',
		email: 'Correo electrónico',
		password: 'Contraseña',
		confirm: 'Confirmar contraseña',
		minLength: 'Mínimo 12 caracteres.',
		submit: 'Crear cuenta de propietario',
		submitting: 'Creando cuenta…',
		mismatch: 'Las contraseñas no coinciden.',
		failed: 'No se pudo completar la configuración inicial.'
	},
	enums: {
		role: {
			owner: 'Propietario',
			manager: 'Encargado'
		}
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
		errorNetwork: 'No se pudo cambiar la contraseña. Revisa la conexión e intenta de nuevo.',
		errorUnauthorized: 'La contraseña actual es incorrecta.',
		errorValidation: 'La contraseña nueva no cumple los requisitos.',
		errorGeneric: 'No se pudo cambiar la contraseña. Intenta de nuevo.'
	}
} satisfies Messages;
