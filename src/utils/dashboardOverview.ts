import type { DashboardSnapshot } from './accountDashboard';
import { aggregateArgon, aggregateCarbon, aggregateMenuBar, menuBarAccount, type AccountQuotaView, type QuotaReason, type QuotaFamily, type QuotaWindow } from './menuBarOverview';
import { DEFAULT_MENU_BAR_PREFERENCES, type MenuBarPreferences } from '../types/config';

export type Availability = 'available' | 'unavailable' | 'unknown';
export interface AccountReadiness {
    view: AccountQuotaView;
    status: Availability;
    reason: QuotaReason | 'ready' | 'below_reserve';
    limits: { family: QuotaFamily; window: QuotaWindow; remaining: number }[];
}
function readiness(view: AccountQuotaView, families: QuotaFamily[], threshold: number): AccountReadiness {
    const rows = (['5h', 'weekly'] as const).flatMap(window => families.map(family => ({ ...view.windows[window][family], family, window })));
    const limits = rows.flatMap(row => row.remaining !== null && row.remaining <= threshold ? [{ family: row.family, window: row.window, remaining: row.remaining }] : []);
    if (view.account.read_status !== 'loaded') return { view, status: 'unknown', reason: 'unreadable', limits: [] };
    if (!view.switchable) return { view, status: 'unavailable', reason: view.account.disabled ? 'disabled' : view.account.quota?.is_forbidden ? 'forbidden' : 'blocked', limits: [] };
    if (limits.length) return { view, status: 'unavailable', reason: 'below_reserve', limits };
    if (rows.every(row => row.remaining !== null && row.remaining > threshold)) return { view, status: 'available', reason: 'ready', limits: [] };
    const reason = (['stale', 'protected', 'conflict', 'expired', 'unknown'] as const).find(reason => rows.some(row => row.reason === reason)) || 'unknown';
    return { view, status: 'unknown', reason, limits: [] };
}
/** Separate personal-detail projection: aggregate dashboardOverview stays identifier-free. */
export function dashboardAccountDetails(snapshot: DashboardSnapshot, preferences: MenuBarPreferences, now: number, staleMinutes = 15, reserve = 10): AccountReadiness[] {
    const families: QuotaFamily[] = preferences.quota_scope === 'all' ? ['gemini', 'other'] : [preferences.quota_scope];
    const threshold = Number.isFinite(reserve) && reserve >= 1 && reserve <= 99 ? reserve : 10;
    return snapshot.accounts.map(account => readiness(menuBarAccount(account, now, staleMinutes), families, threshold));
}

/** Read-only projection of the same cached quota observations used by the menu.
 * Unknown observations are never counted as zero or as a failed login. */
export function dashboardOverview(snapshot: DashboardSnapshot, preferences: MenuBarPreferences, now: number, staleMinutes = 15, reserve = 10) {
    const families: QuotaFamily[] = preferences.quota_scope === 'all' ? ['gemini', 'other'] : [preferences.quota_scope];
    const threshold = Number.isFinite(reserve) && reserve >= 1 && reserve <= 99 ? reserve : 10;
    const views = snapshot.accounts.map(account => menuBarAccount(account, now, staleMinutes));
    let available = 0, lowQuota = 0, unavailable = 0;
    for (const view of views) {
        const state = readiness(view, families, threshold);
        if (state.reason === 'below_reserve') lowQuota++;
        else if (state.status === 'unavailable') unavailable++;
        else if (state.status === 'available') available++;
    }
    const total = snapshot.indexed_total;
    const accounts = { total, available, lowQuota, unavailable, unknown: Math.max(0, total - available - lowQuota - unavailable) };
    const visible = views.filter(view => !(preferences.hide_unavailable ?? DEFAULT_MENU_BAR_PREFERENCES.hide_unavailable) || view.switchable);
    const windows = Object.fromEntries((['5h', 'weekly'] as const).map(window => {
        const summary = aggregateMenuBar(visible, preferences.quota_scope, window, threshold);
        return [window, { ...summary, used: summary.remaining === null ? null : 100 - summary.remaining }];
    })) as Record<QuotaWindow, ReturnType<typeof aggregateMenuBar> & { used: number | null }>;
    return { accounts, windows, threshold, argonWeekly: aggregateArgon(preferences.quota_scope === 'other' ? [] : visible), carbonWeekly: aggregateCarbon(preferences.quota_scope === 'other' ? [] : visible) };
}
