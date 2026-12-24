import { api, type PurchaseOrder, type Supplier } from '$lib/api/client';

const PAGE_SIZE = 200;

export async function load() {
	const [ordersList, suppliersList] = await Promise.all([
		api.listPurchaseOrders({ limit: PAGE_SIZE, offset: 0 }),
		api.listSuppliers({ includeInactive: false, limit: 200, offset: 0 })
	]);

	return {
		orders: ordersList.items ?? [],
		total: ordersList.total ?? 0,
		suppliers: suppliersList.items ?? []
	} satisfies {
		orders: PurchaseOrder[];
		total: number;
		suppliers: Supplier[];
	};
}
