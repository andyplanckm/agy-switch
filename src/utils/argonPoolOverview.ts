import type { DashboardAccount, DashboardSnapshot } from './accountDashboard';
import { menuBarAccount, type FamilyQuota, type QuotaReason } from './menuBarOverview';
import type { BucketValuation } from './quotaValuation';

/** Gemini Models weekly baselines match backend ($175/$35/$5 ÷ $2.0 per 1M tokens). */
export const GEMINI_WEEKLY_BASELINE_TOKENS = {
    ultra: 87_500_000,
    pro: 17_500_000,
    free: 2_500_000,
    unknown: 17_500_000,
} as const;

/** Argon/Carbon weekly baselines match backend ($125/$25/$5 ÷ $3.6 per 1M tokens). */
export const ARGON_TIER_BASELINE_TOKENS = {
    ultra: 34_722_222,
    pro: 6_944_444,
    free: 1_388_889,
    unknown: 6_944_444,
} as const;

/** Capacity assumed for indexed accounts that have no loaded row yet. */
export const ARGON_MISSING_ACCOUNT_TOKENS = GEMINI_WEEKLY_BASELINE_TOKENS.pro;

export type ArgonTier = 'ultra' | 'pro' | 'free' | 'unknown';
export type ArgonTokenSource = 'observed' | 'calibrated' | 'tier_baseline';
export type Gemini4PoolScope = 'all_gemini4';
export type Gemini4ValuationPool = 'gemini' | 'argon' | 'carbon';

export interface ArgonPoolAccount {
    /** Unique slot ID (e.g. `${accountId}:ultra-gemini-weekly`). */
    id: string;
    /** Underlying account ID. */
    accountId: string;
    label: string;
    tier: ArgonTier;
    scope: Gemini4PoolScope;
    poolKey: Gemini4ValuationPool;
    remaining: number | null;
    reason: QuotaReason | null;
    resets: string[];
    /** Total equivalent weekly token capacity of this quota slot. */
    capacityTokens: number;
    /** capacityTokens * remaining / 100; 0 when remaining is unknown. */
    remainingTokens: number;
    /** capacityTokens / totalCapacityTokens, 0..1. */
    weight: number;
    /** weight * 100 rounded to 1 decimal. */
    weightPct: number;
    tokenSource: ArgonTokenSource;
}

export interface RecoveryStep {
    slotId: string;
    accountId: string;
    accountLabel: string;
    scope: Gemini4PoolScope;
    poolKey: Gemini4ValuationPool;
    accountRemainingBefore: number;
    resetTime: string;
    resetTimestamp: number;
    durationMs: number;
    poolBefore: number;
    poolAfter: number;
    poolGain: number;
    gainTokens: number;
    accountWeightPct: number;
}

export interface BurnRecommendation {
    slotId: string;
    accountId: string;
    accountLabel: string;
    scope: Gemini4PoolScope;
    poolKey: Gemini4ValuationPool;
    remaining: number;
    remainingTokens: number;
    capacityTokens: number;
    weightPct: number;
    resetTime: string;
    durationMs: number;
    /** Absolute expiring-token burn rate: remainingTokens per hour until reset. */
    urgencyScore: number;
}

export interface ArgonRecoveryForecast {
    currentPoolRemaining: number | null;
    nextMilestone: RecoveryStep | null;
    timeline: RecoveryStep[];
    fullyRecoveredAt: number | null;
    recommendedAccount: BurnRecommendation | null;
}

export interface ArgonPoolOverview {
    accounts: ArgonPoolAccount[];
    total: number;
    covered: number;
    unknown: number;
    missing: number;
    complete: boolean;
    /** Only exact when every account has a valid observation. Token-weighted. */
    remaining: number | null;
    /** Token-weighted mean of known accounts when coverage is partial. */
    knownMean: number | null;
    /** Sum of account capacities plus missing * baseline. */
    totalCapacityTokens: number;
    /** Sum of known accounts' remaining tokens. */
    totalRemainingTokens: number;
    forecast: ArgonRecoveryForecast;
}

const isWeeklyBucket = (b: BucketValuation) =>
    b.window.toLowerCase().includes('week') || b.bucket_id.toLowerCase().includes('week');

function matchingWeeklyBucket(buckets: BucketValuation[] | undefined, poolKey: Gemini4ValuationPool): BucketValuation | undefined {
    const poolBuckets = (buckets || []).filter(b => b.pool === poolKey);
    if (!poolBuckets.length) return undefined;
    if (poolKey === 'gemini') {
        return poolBuckets.find(b => b.bucket_id.toLowerCase() === 'gemini-weekly')
            ?? poolBuckets.find(isWeeklyBucket);
    }
    if (poolKey === 'argon') {
        return poolBuckets.find(b => b.bucket_id.toLowerCase() === 'gemini-argon-wtu-weekly')
            ?? poolBuckets.find(isWeeklyBucket)
            ?? poolBuckets.find(b => !b.window.toLowerCase().includes('5h') && !b.bucket_id.toLowerCase().includes('5h'));
    }
    return poolBuckets.find(b => b.bucket_id.toLowerCase() === 'gemini-carbon-wtu-weekly')
        ?? poolBuckets.find(isWeeklyBucket);
}

const tierFromName = (value: unknown): ArgonTier => {
    const text = typeof value === 'string' ? value.toLowerCase() : '';
    return text.includes('ultra') ? 'ultra' : text.includes('pro') ? 'pro' : text.includes('free') || text.includes('starter') ? 'free' : 'unknown';
};

function readAccountTier(account: DashboardAccount): ArgonTier {
    const loose = account as unknown as { subscription_tier?: string; quota?: { subscription_tier?: string } | null };
    return tierFromName(loose.subscription_tier ?? loose.quota?.subscription_tier);
}

function accountTier(account: DashboardAccount, capacityTokens: number, source: ArgonTokenSource, poolKey: Gemini4ValuationPool): ArgonTier {
    const explicit = readAccountTier(account);
    if (explicit !== 'unknown') return explicit;
    if (source === 'tier_baseline') return 'unknown';
    const { ultra, pro, free } = poolKey === 'gemini' ? GEMINI_WEEKLY_BASELINE_TOKENS : ARGON_TIER_BASELINE_TOKENS;
    if (capacityTokens >= (ultra + pro) / 2) return 'ultra';
    if (capacityTokens >= (pro + free) / 2) return 'pro';
    return 'free';
}

/** Three-tier capacity per pool slot: valuation total -> extrapolation from used tokens -> tier baseline. */
export function resolvePoolSlotCapacityTokens(
    account: DashboardAccount,
    poolKey: Gemini4ValuationPool,
    remaining: number | null,
    valuationsMap?: Record<string, BucketValuation[]>,
): { capacityTokens: number; tokenSource: ArgonTokenSource; tier: ArgonTier } {
    const bucket = matchingWeeklyBucket(valuationsMap?.[account.id], poolKey);
    const total = bucket?.estimated_total_tokens;
    const explicitTier = readAccountTier(account);
    const baselineTokens = poolKey === 'gemini'
        ? GEMINI_WEEKLY_BASELINE_TOKENS[explicitTier]
        : ARGON_TIER_BASELINE_TOKENS[explicitTier];
    const minSaneKnownTierTokens = explicitTier !== 'unknown' ? Math.round(baselineTokens * 0.5) : 0;

    let capacityTokens: number;
    let tokenSource: ArgonTokenSource;
    if (bucket && typeof total === 'number' && Number.isFinite(total) && total > 0) {
        const roundedTotal = Math.round(total);
        if (bucket.provenance !== 'manual_reference' && minSaneKnownTierTokens > 0 && roundedTotal < minSaneKnownTierTokens) {
            capacityTokens = baselineTokens;
            tokenSource = 'tier_baseline';
        } else {
            capacityTokens = roundedTotal;
            tokenSource = bucket.provenance === 'observed' || bucket.provenance === 'exhausted' ? 'observed'
                : bucket.provenance === 'calibrated' || bucket.provenance === 'manual_reference' ? 'calibrated'
                    : 'tier_baseline';
        }
    } else if (bucket && bucket.used_tokens > 0 && remaining !== null && remaining < 97) {
        const extrapolated = Math.round(bucket.used_tokens / ((100 - remaining) / 100));
        if (minSaneKnownTierTokens > 0 && extrapolated < minSaneKnownTierTokens) {
            capacityTokens = baselineTokens;
            tokenSource = 'tier_baseline';
        } else {
            capacityTokens = extrapolated;
            tokenSource = 'observed';
        }
    } else {
        capacityTokens = baselineTokens;
        tokenSource = 'tier_baseline';
    }
    return { capacityTokens, tokenSource, tier: accountTier(account, capacityTokens, tokenSource, poolKey) };
}

/** Backward-compatible Argon-specific capacity helper. */
export function resolveAccountArgonCapacityTokens(
    account: DashboardAccount,
    remaining: number | null,
    valuationsMap?: Record<string, BucketValuation[]>,
): { capacityTokens: number; tokenSource: ArgonTokenSource; tier: ArgonTier } {
    return resolvePoolSlotCapacityTokens(account, 'argon', remaining, valuationsMap);
}

export function computeArgonRecoveryForecast(
    slots: ArgonPoolAccount[],
    total: number,
    basePoolRemaining: number | null,
    now: number
): ArgonRecoveryForecast {
    if (total <= 0) {
        return {
            currentPoolRemaining: null,
            nextMilestone: null,
            timeline: [],
            fullyRecoveredAt: null,
            recommendedAccount: null,
        };
    }

    const startRemaining = basePoolRemaining ?? 0;

    const eligibleForReset: Array<{
        slot: ArgonPoolAccount;
        remaining: number;
        earliestResetTs: number;
        resetIso: string;
    }> = [];

    const burnCandidates: BurnRecommendation[] = [];

    for (const slot of slots) {
        if (typeof slot.remaining !== 'number') continue;

        const validResets = (slot.resets || [])
            .map(r => Date.parse(r))
            .filter(t => Number.isFinite(t) && t > now);

        if (validResets.length === 0) continue;

        const earliestResetTs = Math.min(...validResets);
        const durationMs = earliestResetTs - now;
        const resetIso = new Date(earliestResetTs).toISOString();

        if (slot.remaining < 100) {
            eligibleForReset.push({ slot, remaining: slot.remaining, earliestResetTs, resetIso });
        }

        if (slot.remaining > 0 && durationMs > 0) {
            const hours = durationMs / (1000 * 3600);
            burnCandidates.push({
                slotId: slot.id,
                accountId: slot.accountId,
                accountLabel: slot.label,
                scope: slot.scope,
                poolKey: slot.poolKey,
                remaining: slot.remaining,
                remainingTokens: slot.remainingTokens,
                capacityTokens: slot.capacityTokens,
                weightPct: slot.weightPct,
                resetTime: resetIso,
                durationMs,
                urgencyScore: slot.remainingTokens / Math.max(hours, 0.1),
            });
        }
    }

    eligibleForReset.sort((a, b) => a.earliestResetTs - b.earliestResetTs);

    let runningPool = startRemaining;
    const timeline: RecoveryStep[] = [];

    for (const item of eligibleForReset) {
        const gain = item.slot.weight * (100 - item.remaining);
        const poolBefore = Number(runningPool.toFixed(1));
        runningPool = Math.min(100, runningPool + gain);
        const poolAfter = Number(runningPool.toFixed(1));

        timeline.push({
            slotId: item.slot.id,
            accountId: item.slot.accountId,
            accountLabel: item.slot.label,
            scope: item.slot.scope,
            poolKey: item.slot.poolKey,
            accountRemainingBefore: item.remaining,
            resetTime: item.resetIso,
            resetTimestamp: item.earliestResetTs,
            durationMs: item.earliestResetTs - now,
            poolBefore,
            poolAfter,
            poolGain: Number(gain.toFixed(1)),
            gainTokens: Math.round(item.slot.capacityTokens * (100 - item.remaining) / 100),
            accountWeightPct: item.slot.weightPct,
        });
    }

    burnCandidates.sort((a, b) => b.urgencyScore - a.urgencyScore);

    return {
        currentPoolRemaining: basePoolRemaining !== null ? Number(basePoolRemaining.toFixed(1)) : null,
        nextMilestone: timeline[0] ?? null,
        timeline,
        fullyRecoveredAt: timeline.length > 0 ? timeline[timeline.length - 1].resetTimestamp : null,
        recommendedAccount: burnCandidates[0] ?? null,
    };
}

interface RawSlot {
    id: string;
    account: DashboardAccount;
    label: string;
    tier: ArgonTier;
    scope: Gemini4PoolScope;
    poolKey: Gemini4ValuationPool;
    quota: FamilyQuota;
}

function slotFingerprint(view: ReturnType<typeof menuBarAccount>) {
    return JSON.stringify(view.windows.weekly.gemini);
}

function extractAccountSlots(account: DashboardAccount, view: ReturnType<typeof menuBarAccount>, conflict: boolean): RawSlot[] {
    const label = account.custom_label || account.name || account.email;
    const tier = readAccountTier(account);
    const conflictQuota: FamilyQuota = { remaining: null, reason: 'conflict', resets: [], pools: 0 };

    return [{
        id: `${account.id}:gemini-weekly`,
        account,
        label,
        tier,
        scope: 'all_gemini4',
        poolKey: 'gemini',
        quota: conflict ? conflictQuota : view.windows.weekly.gemini,
    }];
}

/** Personal Gemini 4 weekly quota pool projection across all enabled accounts,
 * weighted by each account's equivalent weekly token capacity. Unknown accounts
 * keep their capacity weight. */
export function argonPoolOverview(
    snapshot: DashboardSnapshot | null | undefined,
    now: number,
    staleMinutes = 15,
    valuationsMap?: Record<string, BucketValuation[]>,
): ArgonPoolOverview {
    const deduped = new Map<string, { account: DashboardAccount; view: ReturnType<typeof menuBarAccount>; fingerprint: string; conflict: boolean }>();
    for (const account of snapshot?.accounts || []) {
        if (account.disabled) continue;
        const view = menuBarAccount(account, now, staleMinutes);
        const fingerprint = slotFingerprint(view);
        const existing = deduped.get(account.id);
        if (!existing) {
            deduped.set(account.id, { account, view, fingerprint, conflict: false });
        } else if (existing.fingerprint !== fingerprint) {
            existing.conflict = true;
        }
    }

    const rawSlots = [...deduped.values()].flatMap(entry =>
        extractAccountSlots(entry.account, entry.view, entry.conflict),
    );

    const base = rawSlots.map(slot => {
        const capacity = resolvePoolSlotCapacityTokens(slot.account, slot.poolKey, slot.quota.remaining, valuationsMap);
        return { ...slot, ...capacity, tier: slot.tier !== 'unknown' ? slot.tier : capacity.tier };
    });

    const disabledCount = (snapshot?.accounts || []).filter(a => a.disabled).length;
    const rawIndexed = snapshot?.indexed_total;
    const indexed = typeof rawIndexed === 'number' && Number.isSafeInteger(rawIndexed) && rawIndexed >= 0
        ? Math.max(0, rawIndexed - disabledCount)
        : deduped.size;
    const missing = Math.max(0, indexed - deduped.size);
    const total = base.length + missing;
    const totalCapacityTokens = base.reduce((sum, row) => sum + row.capacityTokens, 0) + missing * ARGON_MISSING_ACCOUNT_TOKENS;

    const accounts: ArgonPoolAccount[] = base.map(row => {
        const weight = totalCapacityTokens > 0 ? row.capacityTokens / totalCapacityTokens : 0;
        return {
            id: row.id,
            accountId: row.account.id,
            label: row.label,
            tier: row.tier,
            scope: row.scope,
            poolKey: row.poolKey,
            remaining: row.quota.remaining,
            reason: row.quota.reason,
            resets: row.quota.resets,
            capacityTokens: row.capacityTokens,
            remainingTokens: row.quota.remaining === null ? 0 : Math.round(row.capacityTokens * row.quota.remaining / 100),
            weight,
            weightPct: Number((weight * 100).toFixed(1)),
            tokenSource: row.tokenSource,
        };
    });

    const known = accounts.filter(row => row.remaining !== null);
    const knownCapacity = known.reduce((sum, row) => sum + row.capacityTokens, 0);
    const knownMean = knownCapacity > 0
        ? known.reduce((sum, row) => sum + row.capacityTokens * (row.remaining as number), 0) / knownCapacity
        : null;
    const complete = total > 0 && known.length === total;
    const remaining = complete ? knownMean : null;

    const forecast = computeArgonRecoveryForecast(accounts, total, complete ? remaining : knownMean, now);

    return {
        accounts,
        total,
        covered: known.length,
        unknown: total - known.length,
        missing,
        complete,
        remaining,
        knownMean,
        totalCapacityTokens,
        totalRemainingTokens: known.reduce((sum, row) => sum + row.remainingTokens, 0),
        forecast,
    };
}
