import {
	api,
	type ExpenseCategory,
	type ExpenseListItem,
	type ExpenseStatus,
	type PaymentMethod,
	type SessionUser
} from '$lib/api/client';
import { describeError } from '$lib/api/errors';
import { parseExpenseStatus } from '$lib/expenses';

const PAGE_SIZE = 25;

export type ExpensesTab = 'expenses' | 'categories' | 'summary';

export type ExpenseFilters = {
	q: string;
	category_id: string;
	supplier_id: string;
	status: ExpenseStatus | null;
	overdue: boolean | null;
	date_from: string;
	date_to: string;
};

function optionalParam(raw: string | null): string {
	return raw?.trim() ?? '';
}

function parseOverdue(raw: string | null): boolean | null {
	if (raw === 'true') return true;
	if (raw === 'false') return false;
	return null;
}

/**
 * Expenses workspace loader: reads the active tab and filters from the URL,
 * loads the keyset-paginated expenses page, active categories for pickers, the
 * owner's full category catalog, and active payment methods. Partial failures
 * stay visible per request instead of hiding the whole screen.
 */
export async function load({
	parent,
	url
}: {
	parent: () => Promise<{ user: SessionUser }>;
	url: URL;
}) {
	const { user } = await parent();
	const isOwner = user.role === 'owner';
	const requestedTab = url.searchParams.get('tab');
	const tab: ExpensesTab =
		requestedTab === 'categories' && isOwner
			? 'categories'
			: requestedTab === 'summary' && isOwner
				? 'summary'
				: 'expenses';

	const filters: ExpenseFilters = {
		q: url.searchParams.get('q') ?? '',
		category_id: optionalParam(url.searchParams.get('category_id')),
		supplier_id: optionalParam(url.searchParams.get('supplier_id')),
		status: parseExpenseStatus(url.searchParams.get('status')) ?? null,
		overdue: parseOverdue(url.searchParams.get('overdue')),
		date_from: optionalParam(url.searchParams.get('date_from')),
		date_to: optionalParam(url.searchParams.get('date_to'))
	};
	const beforeId = url.searchParams.get('before_id')?.trim() || null;

	const [expensesResult, categoriesResult, paymentMethodsResult, allCategoriesResult] =
		await Promise.allSettled([
			api.listExpenses({
				q: filters.q.trim() || undefined,
				category_id: filters.category_id || undefined,
				supplier_id: filters.supplier_id || undefined,
				status: filters.status ?? undefined,
				overdue: filters.overdue ?? undefined,
				date_from: filters.date_from || undefined,
				date_to: filters.date_to || undefined,
				limit: PAGE_SIZE,
				before_id: beforeId
			}),
			api.listExpenseCategories(false),
			api.listPaymentMethods(false),
			isOwner
				? api.listExpenseCategories(true)
				: Promise.resolve({ items: [] as ExpenseCategory[] })
		]);

	function errorOf(result: PromiseSettledResult<unknown>): string | null {
		return result.status === 'rejected' ? describeError(result.reason) : null;
	}

	const expenses = expensesResult.status === 'fulfilled' ? expensesResult.value : null;
	const categories =
		categoriesResult.status === 'fulfilled' ? (categoriesResult.value.items ?? []) : [];
	const allCategories =
		isOwner && allCategoriesResult.status === 'fulfilled'
			? (allCategoriesResult.value.items ?? [])
			: [];
	const paymentMethods =
		paymentMethodsResult.status === 'fulfilled'
			? paymentMethodsResult.value.filter((method) => method.is_active && method.wallet_is_active)
			: [];

	return {
		user,
		isOwner,
		tab,
		filters,
		before_id: beforeId,
		items: (expenses?.items ?? []) as ExpenseListItem[],
		has_more: expenses?.has_more ?? false,
		next_before_id: expenses?.next_before_id ?? null,
		categories: categories as ExpenseCategory[],
		allCategories,
		paymentMethods: paymentMethods as PaymentMethod[],
		loadErrors: {
			expenses: errorOf(expensesResult),
			categories: errorOf(categoriesResult),
			paymentMethods: errorOf(paymentMethodsResult),
			allCategories: isOwner ? errorOf(allCategoriesResult) : null
		}
	};
}
