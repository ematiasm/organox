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
		no: 'No',
		name: 'Nombre',
		type: 'Tipo',
		document: 'Documento',
		email: 'Correo electrónico',
		phone: 'Teléfono',
		balance: 'Saldo',
		creditLimit: 'Límite de crédito',
		status: 'Estado',
		identification: 'Identificación',
		pricing: 'Precios',
		stock: 'Stock',
		description: 'Descripción',
		includeInactive: 'Incluir desactivados',
		previous: 'Anterior',
		next: 'Siguiente',
		pageOf: 'Página {page} de {total}',
		activate: 'Activar',
		deactivate: 'Desactivar',
		confirmDeactivation: 'Confirmar desactivación',
		activating: 'Activando…',
		deactivating: 'Desactivando…',
		saving: 'Guardando…',
		unlimited: 'Sin límite',
		cashOnly: '{amount} (solo efectivo)',
		created: 'Creado',
		updated: 'Actualizado',
		serverValidates: 'El servidor valida cada campo; su respuesta es el mensaje de error.',
		serverRejected: 'El servidor rechazó el cambio (HTTP {status}).',
		serverUnreachable: 'No se pudo conectar con el servidor. Intenta de nuevo.'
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
		active: 'Activo',
		inactive: 'Inactivo',
		role: {
			owner: 'Propietario',
			manager: 'Encargado'
		},
		productKind: {
			product: 'Producto',
			service: 'Servicio'
		},
		movementReason: {
			purchase: 'Compra',
			sale: 'Venta',
			return: 'Devolución',
			purchaseReturn: 'Devolución de compra',
			adjustment: 'Ajuste',
			loss: 'Pérdida'
		}
	},
	validation: {
		decimal:
			'Usa solo dígitos, con un "." o "," como separador decimal, sin separador de miles y como máximo {decimals} decimales.'
	},
	products: {
		title: 'Productos',
		new: 'Nuevo producto',
		create: 'Crear producto',
		edit: 'Editar producto',
		searchPlaceholder: 'Buscar por nombre…',
		emptySearch: 'Ningún producto coincide con «{term}».',
		empty: 'Aún no hay productos.',
		total_one: '{count} producto',
		total_other: '{count} productos',
		range_one: '{from}–{to} de {count} producto',
		range_other: '{from}–{to} de {count} productos',
		sku: 'SKU',
		cost: 'Costo',
		price: 'Precio',
		salePrice: 'Precio de venta',
		markup: 'Margen',
		markupPercent: 'Margen %',
		minStock: 'Stock mínimo',
		optionalMinStock: 'Umbral de stock bajo opcional',
		low: 'bajo',
		pricingHint:
			'Costo, precio de venta y margen se mantienen sincronizados: escribe en cualquiera de ellos y los otros dos se actualizan.',
		costRequired: 'Se necesita un costo: un porcentaje de nada no es un precio.',
		servicesNoStock: 'Los servicios no manejan stock.',
		details: 'Detalles del producto',
		lastPurchase: 'Última compra',
		differs: 'difiere',
		onHand: 'Disponible',
		createdUpdated: 'Creado {created} · Actualizado {updated}',
		movements: 'Movimientos de stock',
		noMovements: 'Todavía no hay movimientos registrados.',
		movementsTruncated:
			'Del más nuevo al más antiguo. El endpoint devuelve hasta 50; pueden existir movimientos anteriores.',
		notFound: 'Producto no encontrado',
		notFoundDescription: 'Este producto no existe. El enlace puede estar desactualizado.'
	},
	customers: {
		title: 'Clientes',
		new: 'Nuevo cliente',
		create: 'Crear cliente',
		edit: 'Editar cliente',
		searchPlaceholder: 'Buscar por nombre o documento…',
		emptySearch: 'Ningún cliente coincide con «{term}».',
		empty: 'Aún no hay clientes.',
		total_one: '{count} cliente',
		total_other: '{count} clientes',
		range_one: '{from}–{to} de {count} cliente',
		range_other: '{from}–{to} de {count} clientes',
		details: 'Detalles del cliente',
		creditLimitHint: 'Deja vacío para no tener límite; escribe 0 para solo efectivo.',
		creditLimitPlaceholder: 'Sin límite (dejar vacío)',
		notFound: 'Cliente no encontrado',
		notFoundDescription: 'Este cliente no existe. El enlace puede estar desactualizado.'
	},
	suppliers: {
		title: 'Proveedores',
		new: 'Nuevo proveedor',
		create: 'Crear proveedor',
		edit: 'Editar proveedor',
		searchPlaceholder: 'Buscar por nombre o documento…',
		emptySearch: 'Ningún proveedor coincide con «{term}».',
		empty: 'Aún no hay proveedores.',
		total_one: '{count} proveedor',
		total_other: '{count} proveedores',
		range_one: '{from}–{to} de {count} proveedor',
		range_other: '{from}–{to} de {count} proveedores',
		details: 'Detalles del proveedor',
		creditLimitHint: 'Deja vacío para no tener límite; escribe 0 para solo efectivo.',
		creditLimitPlaceholder: 'Sin límite (dejar vacío)',
		notFound: 'Proveedor no encontrado',
		notFoundDescription: 'Este proveedor no existe. El enlace puede estar desactualizado.'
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
