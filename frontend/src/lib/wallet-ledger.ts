/**
 * Pure wallet ledger math for the settings screen: running balances for the
 * newest-first movement page and the share of each active wallet in the hero
 * distribution bar. Money is handled in integer cents (BigInt) so no float
 * drift can reach a displayed saldo or a percentage.
 */

import { formatCents, parseCents } from './money.ts';

/** Same recent-history window the endpoint supports for the ledger table. */
export const MOVEMENT_LIMIT = 50;

/** Tailwind token utilities cycled across distribution segments. */
export const DISTRIBUTION_TONES = [
	'bg-primary',
	'bg-brand',
	'bg-warn',
	'bg-muted-foreground'
] as const;

export type DistributionTone = (typeof DISTRIBUTION_TONES)[number];

export interface LedgerMovementLike {
	signed_amount: string;
}

export interface LedgerRow<T extends LedgerMovementLike> {
	movement: T;
	/** Running saldo after this movement, in canonical two-decimal form. */
	runningBalance: string;
}

export interface WalletLedger<T extends LedgerMovementLike> {
	rows: LedgerRow<T>[];
	/** A full page came back, so older movements may exist. */
	truncated: boolean;
}

export interface WalletBalanceInput {
	id: string;
	name: string;
	balance: string;
}

export interface WalletShare {
	id: string;
	name: string;
	balance: string;
	roundedPercent: number;
	tone: DistributionTone;
}

export interface WalletDistribution {
	/** Net sum of every active wallet balance, negative balances included. */
	total: string;
	/** Sum of the positive balances; denominator of the slice percentages. */
	positiveTotal: string;
	slices: WalletShare[];
}

/**
 * Derive each row's running balance from the wallet's current balance and the
 * newest-first movement list: for row `i`, the saldo is the current balance
 * minus the signed sum of the rows newer than it (rows `0..i-1`). `limit` caps
 * the rows rendered, and `truncated` is set when the supplied page reached that
 * cap, so older movements may exist.
 */
export function buildWalletLedger<T extends LedgerMovementLike>(
	balance: string,
	movements: readonly T[],
	limit = MOVEMENT_LIMIT
): WalletLedger<T> {
	const balanceCents = parseCents(balance) ?? 0n;
	const rows: LedgerRow<T>[] = [];
	let signedSoFar = 0n;

	for (const movement of movements.slice(0, limit)) {
		rows.push({
			movement,
			runningBalance: formatCents(balanceCents - signedSoFar)
		});
		signedSoFar += parseCents(movement.signed_amount) ?? 0n;
	}

	return { rows, truncated: movements.length >= limit };
}

/**
 * Split the positive active wallet balances into rounded whole percentages
 * that sum to 100 using the largest-remainder method. `total` is the net sum of
 * all active balances (negatives included), while the percentages are shares
 * of `positiveTotal`, the sum of the positive balances. Non-positive balances
 * hold no share; when the net or positive total is not positive there is
 * nothing to distribute and no slices are returned, so the screen renders no
 * bar or legend.
 */
export function computeWalletDistribution(
	wallets: readonly WalletBalanceInput[]
): WalletDistribution {
	const parsed = wallets.map((wallet) => ({
		...wallet,
		cents: parseCents(wallet.balance) ?? 0n
	}));
	const totalCents = parsed.reduce((sum, wallet) => sum + wallet.cents, 0n);
	const positive = parsed.filter((wallet) => wallet.cents > 0n);
	const positiveTotal = positive.reduce((sum, wallet) => sum + wallet.cents, 0n);

	if (totalCents <= 0n || positiveTotal <= 0n) {
		return { total: formatCents(totalCents), positiveTotal: formatCents(positiveTotal), slices: [] };
	}

	const exact = positive.map((wallet) => {
		const scaled = wallet.cents * 100n;
		return {
			wallet,
			floor: scaled / positiveTotal,
			remainder: scaled % positiveTotal
		};
	});
	const percents = exact.map((item) => Number(item.floor));
	const allocated = percents.reduce((sum, percent) => sum + percent, 0);
	const leftover = 100 - allocated;
	const order = exact
		.map((_, index) => index)
		.sort((a, b) => {
			const remA = exact[a]!.remainder;
			const remB = exact[b]!.remainder;
			if (remB > remA) return 1;
			if (remB < remA) return -1;
			const centsA = exact[a]!.wallet.cents;
			const centsB = exact[b]!.wallet.cents;
			if (centsB > centsA) return 1;
			if (centsB < centsA) return -1;
			return a - b;
		});

	for (let index = 0; index < leftover; index += 1) {
		const target = order[index % order.length];
		if (target !== undefined) percents[target] = (percents[target] ?? 0) + 1;
	}

	return {
		total: formatCents(totalCents),
		positiveTotal: formatCents(positiveTotal),
		slices: positive.map((wallet, index) => ({
			id: wallet.id,
			name: wallet.name,
			balance: wallet.balance,
			roundedPercent: percents[index] ?? 0,
			tone: DISTRIBUTION_TONES[index % DISTRIBUTION_TONES.length]!
		}))
	};
}
