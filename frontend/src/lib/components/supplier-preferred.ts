/**
 * Local state updates after toggling a product's preferred supplier
 * (odd/tasks/purchase-orders.md, T7, S3).
 *
 * The server owns the one-preferred-per-product invariant and answers with the
 * updated product-supplier cost row. The product drawer's list is per product,
 * so marking one supplier preferred clears every other row of that list; the
 * supplier drawer's list is per supplier and only the matching product changes.
 */

import type { ProductSupplierCost, SupplierProductCost } from '../api/client.ts';

export function applyPreferredProductSupplierCost(
	rows: ProductSupplierCost[],
	updated: ProductSupplierCost
): ProductSupplierCost[] {
	return rows.map((row) => {
		if (row.supplier_id === updated.supplier_id) return { ...row, ...updated };
		return updated.is_preferred ? { ...row, is_preferred: false } : row;
	});
}

export function applyPreferredSupplierProductCost(
	rows: SupplierProductCost[],
	productId: string,
	updated: ProductSupplierCost
): SupplierProductCost[] {
	return rows.map((row) =>
		row.product_id === productId ? { ...row, is_preferred: updated.is_preferred } : row
	);
}
