import {
	api,
	type PaymentMethod,
	type PayrollProfileSummary,
	type PayrollSettlementListItem,
	type PayrollSettlementStatus,
	type SessionUser,
	type User
} from '$lib/api/client';
import { describeError } from '$lib/api/errors';
import { parsePayrollSettlementStatus } from '$lib/payroll';

const PAGE_SIZE = 25;

export type PayrollTab = 'settlements' | 'employees';

export type PayrollSettlementFilters = {
	q: string;
	profile_id: string;
	status: PayrollSettlementStatus | null;
	overdue: boolean | null;
	date_from: string;
	date_to: string;
};

export type PayrollEmployeeFilters = {
	q: string;
	active_only: boolean;
};

function optionalParam(raw: string | null): string {
	return raw?.trim() ?? '';
}

function parseBoolean(raw: string | null): boolean | null {
	if (raw === 'true' || raw === '1') return true;
	if (raw === 'false' || raw === '0') return false;
	return null;
}

function parseActiveOnly(raw: string | null): boolean {
	return raw === 'true' || raw === '1';
}

/**
 * Payroll workspace loader (owner-only). Reads the active tab (`settlements` or
 * `employees`) and the tab's filters from the URL, then loads settlements,
 * payroll profiles, active users for new profiles, and active payment methods.
 * Managers get `canManage: false` without firing guaranteed-403 requests, and
 * owner requests report partial failures per resource.
 */
export async function load({
	parent,
	url
}: {
	parent: () => Promise<{ user: SessionUser }>;
	url: URL;
}) {
	const { user } = await parent();
	const canManage = user.role === 'owner';
	const requestedTab = url.searchParams.get('tab');
	const tab: PayrollTab = requestedTab === 'employees' ? 'employees' : 'settlements';

	const rawQ = url.searchParams.get('q') ?? '';
	const requestedStatus = url.searchParams.get('status');
	const overdueRaw = url.searchParams.get('overdue') ?? url.searchParams.get('overdue_only');
	const profileId = optionalParam(
		url.searchParams.get('profile_id') ?? url.searchParams.get('payroll_profile_id')
	);
	const filters: PayrollSettlementFilters = {
		q: tab === 'settlements' ? rawQ : '',
		profile_id: profileId,
		status: parsePayrollSettlementStatus(requestedStatus) ?? null,
		overdue: parseBoolean(overdueRaw),
		date_from: optionalParam(url.searchParams.get('date_from')),
		date_to: optionalParam(url.searchParams.get('date_to'))
	};
	const employeeFilters: PayrollEmployeeFilters = {
		q: tab === 'employees' ? rawQ : '',
		active_only: parseActiveOnly(url.searchParams.get('active_only'))
	};
	const beforeId = url.searchParams.get('before_id')?.trim() || null;
	const settlementId = optionalParam(url.searchParams.get('settlement')) || null;

	const emptyState = {
		user,
		canManage,
		tab,
		filters,
		employeeFilters,
		before_id: beforeId,
		settlement_id: null as string | null,
		items: [] as PayrollSettlementListItem[],
		has_more: false,
		next_before_id: null as string | null,
		profiles: [] as PayrollProfileSummary[],
		allProfiles: [] as PayrollProfileSummary[],
		users: [] as User[],
		paymentMethods: [] as PaymentMethod[],
		loadErrors: {
			settlements: null as string | null,
			profiles: null as string | null,
			allProfiles: null as string | null,
			users: null as string | null,
			paymentMethods: null as string | null
		}
	};

	if (!canManage) return emptyState;

	const allProfilesPromise = api.listPayrollProfiles({ include_inactive: true });
	const profilesPromise =
		employeeFilters.q.trim() !== '' || employeeFilters.active_only
			? api.listPayrollProfiles({
					q: employeeFilters.q.trim() || undefined,
					include_inactive: !employeeFilters.active_only
				})
			: allProfilesPromise;

	const [settlementsResult, profilesResult, allProfilesResult, usersResult, paymentMethodsResult] =
		await Promise.allSettled([
			api.listPayrollSettlements({
				q: filters.q.trim() || undefined,
				payroll_profile_id: filters.profile_id || undefined,
				status: filters.status ?? undefined,
				overdue_only: filters.overdue ?? undefined,
				date_from: filters.date_from || undefined,
				date_to: filters.date_to || undefined,
				limit: PAGE_SIZE,
				before_id: beforeId
			}),
			profilesPromise,
			allProfilesPromise,
			api.listUsers(),
			api.listPaymentMethods(false)
		]);

	function errorOf(result: PromiseSettledResult<unknown>): string | null {
		return result.status === 'rejected' ? describeError(result.reason) : null;
	}

	const settlements = settlementsResult.status === 'fulfilled' ? settlementsResult.value : null;
	const profiles =
		profilesResult.status === 'fulfilled' ? (profilesResult.value.items ?? []) : [];
	const allProfiles =
		allProfilesResult.status === 'fulfilled' ? (allProfilesResult.value.items ?? []) : [];
	const users =
		usersResult.status === 'fulfilled' ? usersResult.value.filter((entry) => entry.is_active) : [];
	const paymentMethods =
		paymentMethodsResult.status === 'fulfilled'
			? paymentMethodsResult.value.filter((method) => method.is_active && method.wallet_is_active)
			: [];

	return {
		user,
		canManage,
		tab,
		filters,
		employeeFilters,
		before_id: beforeId,
		settlement_id: settlementId,
		items: (settlements?.items ?? []) as PayrollSettlementListItem[],
		has_more: settlements?.has_more ?? false,
		next_before_id: settlements?.next_before_id ?? null,
		profiles: profiles as PayrollProfileSummary[],
		allProfiles: allProfiles as PayrollProfileSummary[],
		users,
		paymentMethods,
		loadErrors: {
			settlements: errorOf(settlementsResult),
			profiles: errorOf(profilesResult),
			allProfiles: errorOf(allProfilesResult),
			users: errorOf(usersResult),
			paymentMethods: errorOf(paymentMethodsResult)
		}
	};
}
