import React, { useState, useEffect, useMemo, useCallback } from 'react';
import { createPortal } from 'react-dom';
import {
    Activity,
    AlertCircle,
    BarChart3,
    Calendar,
    ChevronDown,
    ChevronRight,
    Clock,
    DollarSign,
    Filter,
    Flame,
    Gauge,
    Layers,
    Play,
    RefreshCw,
    RotateCcw,
    Sliders,
    Square,
    TrendingDown,
    TrendingUp,
    Users,
    X,
} from 'lucide-react';
import { useTranslation } from 'react-i18next';
import { request } from '../../utils/request';
import { cn } from '../../utils/cn';
import { formatCurrencyCompact } from '../../utils/currency';
import { useConfigStore } from '../../stores/useConfigStore';
import { usePrivacyMode, maskEmail } from '../../utils/privacy';
import { fetchAccountQuota } from '../../services/accountService';
import { showToast } from '../common/ToastContainer';
import { formatTimeRemaining, parseFlexibleDate } from '../../utils/format';
import {
    formatCompactTokens,
    type AccountQuotaValuation,
    type BucketValuation,
    type QuotaValuationResponse,
} from '../../utils/quotaValuation';

export interface RawCycleCheckpoint {
    ts?: number;
    last_ts?: number;
    timestamp?: number;
    remaining_fraction: number;
    delta_fraction?: number;
    solo_calibrated?: boolean;
}

export interface CycleCheckpoint {
    timestamp: number;
    lastTimestamp: number;
    remaining_fraction: number;
    delta_fraction: number;
    soloCalibrated: boolean;
}

export interface RawQuotaCycleRecord {
    cycle_id: string;
    account_id: string;
    pool: string;
    window: string;
    cycle_start_ts?: number;
    start_time?: string;
    reset_ts?: number;
    reset_time: string;
    first_observed_remaining: number;
    latest_remaining: number;
    min_remaining: number;
    consumed_fraction: number;
    last_delta_fraction: number;
    sample_count: number;
    status: string;
    provenance?: string;
    used_usd?: number;
    estimated_total_usd?: number | null;
    prev_cycle_total_usd?: number | null;
    delta_total_usd?: number | null;
    delta_total_pct?: number | null;
    checkpoints?: RawCycleCheckpoint[];
    email?: string;
    subscription_tier?: string;
}

export interface QuotaCycleRecord {
    row_key: string;
    cycle_id: string;
    account_id: string;
    pool: 'gemini' | 'third_party' | 'argon' | 'carbon' | 'unknown';
    window: string;
    start_time: string;
    reset_time: string;
    reset_ts: number;
    first_observed_remaining: number;
    latest_remaining: number;
    min_remaining: number;
    consumed_fraction: number;
    last_delta_fraction: number;
    sample_count: number;
    status: 'active' | 'completed';
    provenance?: string;
    used_usd?: number;
    estimated_total_usd?: number;
    prev_cycle_total_usd?: number;
    delta_total_usd?: number;
    delta_total_pct?: number;
    checkpoints: CycleCheckpoint[];
    email?: string;
    subscription_tier?: string;
}

export interface RawQuotaCycleAccountGroup {
    account_id: string;
    email: string;
    subscription_tier?: string | null;
    records: RawQuotaCycleRecord[];
}

export interface QuotaCycleAccountSummary {
    account_id: string;
    email: string;
    total_cycles: number;
    active_cycles: number;
    total_consumed_usd: number;
    latest_reset_time?: string;
}

export interface QuotaCycleHistoryResponse {
    accounts?: RawQuotaCycleAccountGroup[];
    cycles?: RawQuotaCycleRecord[];
    accounts_summary?: QuotaCycleAccountSummary[];
    currency: 'usd' | 'cny' | 'both' | string;
    usd_to_cny_rate: number;
    fetched_at?: number;
    queried_at?: number;
}

export type QuotaMeterTab = 'meter' | 'cycles' | 'calibration';

function normalizePool(pool: string): 'gemini' | 'third_party' | 'argon' | 'carbon' | 'unknown' {
    const lower = (pool || '').toLowerCase();
    if (lower === 'gemini') return 'gemini';
    if (lower === 'third_party' || lower === '3p') return 'third_party';
    if (lower === 'argon') return 'argon';
    if (lower === 'carbon') return 'carbon';
    return 'unknown';
}

function formatPoolLabel(pool: QuotaCycleRecord['pool']): string {
    switch (pool) {
        case 'gemini':
            return 'Gemini';
        case 'third_party':
            return 'Claude & GPT';
        case 'argon':
            return 'Gemini 4 Argon';
        case 'carbon':
            return 'Gemini 4 Carbon';
        default:
            return pool;
    }
}

function formatPoolShort(pool: QuotaCycleRecord['pool']): string {
    switch (pool) {
        case 'gemini':
            return 'Gem';
        case 'third_party':
            return '3P';
        case 'argon':
            return 'Arg';
        case 'carbon':
            return 'Cbn';
        default:
            return pool.slice(0, 3);
    }
}

function formatTierDisplay(tier?: string | null): string {
    const lower = (tier || '').toLowerCase();
    if (lower.includes('ultra')) return 'Google AI Ultra';
    if (lower.includes('pro')) return 'Google AI Pro';
    if (lower.includes('free') || lower.includes('starter')) return 'Free / Starter';
    return tier || 'Standard';
}

function formatUnits(u: number | undefined | null): string {
    if (u == null || !Number.isFinite(u) || u <= 0) return '0.000 u';
    if (u < 1) return `${u.toFixed(3)} u`;
    if (u < 100) return `${u.toFixed(2)} u`;
    return `${u.toFixed(1)} u`;
}

function formatCapacityUnits(u: number | undefined | null): string {
    if (u == null || !Number.isFinite(u) || u <= 0) return '—';
    if (u < 100) return `${u.toFixed(2)}u`;
    return `${u.toFixed(1)}u`;
}

function normalizeRecord(
    rec: RawQuotaCycleRecord,
    accountId: string,
    email?: string,
    subscriptionTier?: string | null
): QuotaCycleRecord {
    const pool = normalizePool(rec.pool);
    const windowNorm = (rec.window || '').toLowerCase().includes('week') ? 'weekly' : '5h';
    const startTime =
        rec.start_time ||
        (rec.cycle_start_ts && rec.cycle_start_ts > 0
            ? new Date(rec.cycle_start_ts * 1000).toISOString()
            : '');
    const resetTs =
        rec.reset_ts ??
        (rec.reset_time ? Math.floor(new Date(rec.reset_time).getTime() / 1000) || 0 : 0);

    const rawCheckpoints = Array.isArray(rec.checkpoints) ? rec.checkpoints : [];
    const checkpoints: CycleCheckpoint[] = rawCheckpoints
        .map((cp, idx) => {
            const prev =
                idx > 0 ? rawCheckpoints[idx - 1].remaining_fraction : rec.first_observed_remaining;
            const delta =
                cp.delta_fraction ?? (idx === 0 ? 0 : cp.remaining_fraction - prev);
            const firstTs = cp.timestamp ?? cp.ts ?? 0;
            const lastTs = cp.last_ts && cp.last_ts >= firstTs ? cp.last_ts : firstTs;
            return {
                timestamp: firstTs,
                lastTimestamp: lastTs,
                remaining_fraction: cp.remaining_fraction,
                delta_fraction: delta,
                soloCalibrated: Boolean(cp.solo_calibrated),
            };
        })
        .reverse();

    const trustworthyDeltaPct =
        (rec.provenance === 'observed' || rec.provenance === 'exhausted' || rec.provenance === 'calibrated') &&
        rec.delta_total_pct != null &&
        Math.abs(rec.delta_total_pct) <= 100
            ? rec.delta_total_pct
            : undefined;

    return {
        row_key: `${accountId}:${pool}:${rec.cycle_id}`,
        cycle_id: rec.cycle_id,
        account_id: accountId,
        pool,
        window: windowNorm,
        start_time: startTime,
        reset_time: rec.reset_time,
        reset_ts: resetTs,
        first_observed_remaining: rec.first_observed_remaining,
        latest_remaining: rec.latest_remaining,
        min_remaining: rec.min_remaining,
        consumed_fraction: rec.consumed_fraction,
        last_delta_fraction: rec.last_delta_fraction,
        sample_count: rec.sample_count,
        status: rec.status === 'completed' ? 'completed' : 'active',
        provenance: rec.provenance,
        used_usd: rec.used_usd ?? 0,
        estimated_total_usd: rec.estimated_total_usd ?? undefined,
        prev_cycle_total_usd: rec.prev_cycle_total_usd ?? undefined,
        delta_total_usd:
            trustworthyDeltaPct != null ? (rec.delta_total_usd ?? undefined) : undefined,
        delta_total_pct: trustworthyDeltaPct,
        checkpoints,
        email: email || rec.email,
        subscription_tier: (subscriptionTier ?? rec.subscription_tier) || undefined,
    };
}

interface CanonicalPoolSlot {
    key: string;
    pool: 'gemini' | 'third_party';
    window: '5h' | 'weekly';
    zhTitle: string;
    enTitle: string;
    bucket?: BucketValuation;
}

const FOUR_POOL_SPECS: Array<{
    key: string;
    pool: 'gemini' | 'third_party';
    window: '5h' | 'weekly';
    zhTitle: string;
    enTitle: string;
}> = [
    { key: 'gemini-5h', pool: 'gemini', window: '5h', zhTitle: 'Gemini 5小时池', enTitle: 'Gemini 5h Pool' },
    { key: 'gemini-weekly', pool: 'gemini', window: 'weekly', zhTitle: 'Gemini 周池', enTitle: 'Gemini Weekly Pool' },
    { key: '3p-5h', pool: 'third_party', window: '5h', zhTitle: 'Claude & GPT 5小时池', enTitle: 'Claude & GPT 5h Pool' },
    { key: '3p-weekly', pool: 'third_party', window: 'weekly', zhTitle: 'Claude & GPT 周池', enTitle: 'Claude & GPT Weekly Pool' },
];

interface QuotaCycleModalProps {
    isOpen: boolean;
    onClose: () => void;
    initialAccountId?: string;
    initialTab?: QuotaMeterTab;
}

export default function QuotaCycleModal({
    isOpen,
    onClose,
    initialAccountId,
    initialTab,
}: QuotaCycleModalProps) {
    const { i18n } = useTranslation();
    const isZh = i18n.language.startsWith('zh');
    const { config } = useConfigStore();
    const [privacyMode] = usePrivacyMode();
    const currencyMode = (config?.quota_valuation?.currency ?? 'usd') as 'usd' | 'cny' | 'both';

    const [activeTab, setActiveTab] = useState<QuotaMeterTab>('cycles');
    const [loading, setLoading] = useState(false);
    const [refreshingCloud, setRefreshingCloud] = useState(false);
    const [soloBusy, setSoloBusy] = useState(false);
    const [soloDurationMins, setSoloDurationMins] = useState<number>(20);
    const [nowSec, setNowSec] = useState<number>(() => Math.floor(Date.now() / 1000));

    const [data, setData] = useState<QuotaCycleHistoryResponse | null>(null);
    const [valuationResp, setValuationResp] = useState<QuotaValuationResponse | null>(null);
    const [error, setError] = useState<string | null>(null);

    // 过滤条件
    const [selectedAccount, setSelectedAccount] = useState<string>(initialAccountId || 'all');
    const [meterAccountId, setMeterAccountId] = useState<string>(initialAccountId || '');
    const [selectedPool, setSelectedPool] = useState<string>('all');
    const [selectedWindow, setSelectedWindow] = useState<string>('all');
    const [selectedStatus, setSelectedStatus] = useState<string>('all');

    // 展开检查点详情的行
    const [expandedCycleKey, setExpandedCycleKey] = useState<string | null>(null);

    const loadData = useCallback(async () => {
        setLoading(true);
        setError(null);
        try {
            const [cycleRes, valRes] = await Promise.allSettled([
                request<QuotaCycleHistoryResponse>('get_quota_cycle_history', {}),
                request<QuotaValuationResponse>('get_account_quota_valuations', {}),
            ]);
            if (cycleRes.status === 'fulfilled') {
                setData(cycleRes.value);
            } else {
                throw cycleRes.reason;
            }
            if (valRes.status === 'fulfilled' && valRes.value) {
                setValuationResp(valRes.value);
            }
        } catch (err: any) {
            setError(err?.toString() || 'Failed to fetch cycle history');
        } finally {
            setLoading(false);
        }
    }, []);

    useEffect(() => {
        if (!isOpen) return;
        const rootEl = document.getElementById('root');
        const prevAriaHidden = rootEl?.getAttribute('aria-hidden') ?? null;
        if (rootEl) {
            rootEl.setAttribute('aria-hidden', 'true');
        }
        return () => {
            if (!rootEl) return;
            if (prevAriaHidden === null) {
                rootEl.removeAttribute('aria-hidden');
            } else {
                rootEl.setAttribute('aria-hidden', prevAriaHidden);
            }
        };
    }, [isOpen]);

    useEffect(() => {
        if (isOpen) {
            const defaultTab: QuotaMeterTab = initialTab ?? (initialAccountId ? 'meter' : 'cycles');
            setActiveTab(defaultTab);
            setSelectedAccount(initialAccountId || 'all');
            if (initialAccountId) {
                setMeterAccountId(initialAccountId);
            }
            setExpandedCycleKey(null);
            setNowSec(Math.floor(Date.now() / 1000));
            void loadData();
        }
    }, [isOpen, initialAccountId, initialTab, loadData]);

    // 挑选当前 Quota Meter 目标账号（优先用户选中 -> 当前激活账号 -> 第一个账号）
    const valuationAccounts = useMemo<AccountQuotaValuation[]>(
        () => valuationResp?.accounts ?? [],
        [valuationResp]
    );

    const activeMeterAccount = useMemo<AccountQuotaValuation | null>(() => {
        if (!valuationAccounts.length) return null;
        if (meterAccountId) {
            const exact = valuationAccounts.find(a => a.account_id === meterAccountId);
            if (exact) return exact;
        }
        if (selectedAccount !== 'all') {
            const fromFilter = valuationAccounts.find(a => a.account_id === selectedAccount);
            if (fromFilter) return fromFilter;
        }
        return valuationAccounts.find(a => a.is_active) ?? valuationAccounts[0];
    }, [valuationAccounts, meterAccountId, selectedAccount]);

    const activeSharingMode = (activeMeterAccount?.sharing_mode || 'auto') as 'auto' | 'solo' | 'shared';
    const activeIsShared = useMemo(() => {
        if (!activeMeterAccount) return true;
        if (typeof activeMeterAccount.effective_is_shared === 'boolean') {
            return activeMeterAccount.effective_is_shared;
        }
        if (activeSharingMode === 'solo') return false;
        if (activeSharingMode === 'shared') return true;
        return (activeMeterAccount.subscription_tier || '').toLowerCase().includes('ultra');
    }, [activeMeterAccount, activeSharingMode]);

    const handleChangeSharingMode = async (mode: 'auto' | 'solo' | 'shared') => {
        if (!activeMeterAccount || soloBusy) return;
        setSoloBusy(true);
        try {
            const next = await request<QuotaValuationResponse>('set_account_sharing_mode', {
                accountId: activeMeterAccount.account_id,
                mode,
            });
            setValuationResp(next);
            showToast(
                isZh ? '已更新账号使用属性并重新折算' : 'Updated account sharing mode',
                'success'
            );
        } catch (err: any) {
            showToast(err?.toString() || (isZh ? '更新失败' : 'Update failed'), 'error');
        } finally {
            setSoloBusy(false);
        }
    };

    const soloRemainingSecs = useMemo(() => {
        const exp = activeMeterAccount?.solo_calibration_expires_at;
        if (!exp || exp <= nowSec) return 0;
        return exp - nowSec;
    }, [activeMeterAccount?.solo_calibration_expires_at, nowSec]);

    // 独享校准进行中时每秒跳动倒计时
    useEffect(() => {
        if (!isOpen || soloRemainingSecs <= 0) return;
        const timer = window.setInterval(() => {
            setNowSec(Math.floor(Date.now() / 1000));
        }, 1000);
        return () => window.clearInterval(timer);
    }, [isOpen, soloRemainingSecs > 0]);

    const handleLiveRefresh = async () => {
        const targetId = activeMeterAccount?.account_id;
        setRefreshingCloud(true);
        try {
            if (targetId && activeTab === 'meter') {
                await fetchAccountQuota(targetId);
            }
            await loadData();
        } catch {
            await loadData();
        } finally {
            setRefreshingCloud(false);
        }
    };

    const handleToggleSoloCalibration = async () => {
        if (!activeMeterAccount || soloBusy) return;
        setSoloBusy(true);
        try {
            if (soloRemainingSecs > 0) {
                const next = await request<QuotaValuationResponse>('stop_solo_calibration', {
                    accountId: activeMeterAccount.account_id,
                });
                setValuationResp(next);
                showToast(
                    isZh ? '已结束独享校准并保存本段斜率样本' : 'Solo calibration stopped and sample saved',
                    'success'
                );
            } else {
                const next = await request<QuotaValuationResponse>('start_solo_calibration', {
                    accountId: activeMeterAccount.account_id,
                    durationMinutes: soloDurationMins,
                });
                setValuationResp(next);
                setNowSec(Math.floor(Date.now() / 1000));
                showToast(
                    isZh
                        ? `已开启 ${soloDurationMins} 分钟独享校准（每 60 秒自动高频采样）`
                        : `Started ${soloDurationMins}m solo calibration (60s auto-polling)`,
                    'success'
                );
            }
            await loadData();
        } catch (err: any) {
            showToast(err?.toString() || (isZh ? '操作失败' : 'Operation failed'), 'error');
        } finally {
            setSoloBusy(false);
        }
    };

    const handleResetCalibration = async (pool?: string, windowKey?: string) => {
        if (!activeMeterAccount) return;
        setSoloBusy(true);
        try {
            const next = await request<QuotaValuationResponse>('reset_pool_calibration', {
                accountId: activeMeterAccount.account_id,
                pool: pool ?? null,
                window: windowKey ?? null,
            });
            setValuationResp(next);
            showToast(isZh ? '已重置校准样本库' : 'Calibration samples reset', 'success');
        } catch (err: any) {
            showToast(err?.toString() || (isZh ? '重置失败' : 'Reset failed'), 'error');
        } finally {
            setSoloBusy(false);
        }
    };

    // 组装标准 4 池卡片数据（Gemini 5h / Gemini 周池 / Claude & GPT 5h / Claude & GPT 周池）
    const fourPoolCards = useMemo<CanonicalPoolSlot[]>(() => {
        const buckets = activeMeterAccount?.buckets ?? [];
        return FOUR_POOL_SPECS.map(spec => {
            const match = buckets.find(b => {
                const isWeek = b.window.toLowerCase().includes('week') || b.bucket_id.toLowerCase().includes('week');
                const winMatch = spec.window === 'weekly' ? isWeek : !isWeek;
                const poolMatch = b.pool === spec.pool;
                return poolMatch && winMatch;
            });
            return {
                ...spec,
                bucket: match,
            };
        });
    }, [activeMeterAccount]);

    // 将后端按账号分组的 records 或兼容 cycles 扁平化
    const { allCycles, accountsSummary } = useMemo(() => {
        if (!data) {
            return { allCycles: [] as QuotaCycleRecord[], accountsSummary: [] as QuotaCycleAccountSummary[] };
        }

        const cycles: QuotaCycleRecord[] = [];
        const summaries: QuotaCycleAccountSummary[] = [];

        if (Array.isArray(data.accounts)) {
            for (const acc of data.accounts) {
                const tierLower = (acc.subscription_tier || '').toLowerCase();
                const isFreeTier = tierLower === 'free' || tierLower.includes('starter');
                const accCycles: QuotaCycleRecord[] = [];

                for (const rec of acc.records || []) {
                    const norm = normalizeRecord(rec, acc.account_id, acc.email, acc.subscription_tier);
                    if (isFreeTier && norm.window === '5h') {
                        continue;
                    }
                    accCycles.push(norm);
                    cycles.push(norm);
                }

                if (accCycles.length > 0) {
                    summaries.push({
                        account_id: acc.account_id,
                        email: acc.email,
                        total_cycles: accCycles.length,
                        active_cycles: accCycles.filter(c => c.status === 'active').length,
                        total_consumed_usd: accCycles.reduce((s, c) => s + (c.used_usd ?? 0), 0),
                        latest_reset_time: accCycles[0]?.reset_time,
                    });
                }
            }
        } else if (Array.isArray(data.cycles)) {
            const accMap = new Map<string, QuotaCycleAccountSummary>();
            for (const rec of data.cycles) {
                const norm = normalizeRecord(rec, rec.account_id, rec.email, rec.subscription_tier);
                cycles.push(norm);
                const existing = accMap.get(norm.account_id) || {
                    account_id: norm.account_id,
                    email: norm.email || norm.account_id.slice(0, 8),
                    total_cycles: 0,
                    active_cycles: 0,
                    total_consumed_usd: 0,
                };
                existing.total_cycles += 1;
                if (norm.status === 'active') existing.active_cycles += 1;
                existing.total_consumed_usd += norm.used_usd ?? 0;
                accMap.set(norm.account_id, existing);
            }
            summaries.push(...(data.accounts_summary || Array.from(accMap.values())));
        }

        cycles.sort((a, b) => b.reset_ts - a.reset_ts);
        return { allCycles: cycles, accountsSummary: summaries };
    }, [data]);

    // 过滤后的周期列表
    const filteredCycles = useMemo(() => {
        return allCycles.filter(c => {
            if (selectedAccount !== 'all' && c.account_id !== selectedAccount) return false;
            if (selectedPool !== 'all' && c.pool !== selectedPool) return false;
            if (selectedWindow !== 'all') {
                const isWeekly = c.window.toLowerCase().includes('week');
                if (selectedWindow === 'weekly' && !isWeekly) return false;
                if (selectedWindow === '5h' && isWeekly) return false;
            }
            if (selectedStatus !== 'all' && c.status !== selectedStatus) return false;
            return true;
        });
    }, [allCycles, selectedAccount, selectedPool, selectedWindow, selectedStatus]);

    // 汇总指标计算
    const metrics = useMemo(() => {
        if (allCycles.length === 0) {
            return {
                totalCycles: 0,
                activeCycles: 0,
                totalConsumedUsd: 0,
                totalConsumedCny: 0,
                totalCheckpoints: 0,
                avgDeltaPct: 0,
            };
        }
        const active = filteredCycles.filter(c => c.status === 'active').length;
        const totalUsedUsd = filteredCycles.reduce((sum, c) => sum + (c.used_usd ?? 0), 0);
        const rate = data?.usd_to_cny_rate || 7.2;
        const totalCheckpoints = filteredCycles.reduce((sum, c) => sum + (c.checkpoints?.length || 0), 0);

        const cyclesWithDelta = filteredCycles.filter(c => c.delta_total_pct != null);
        const avgDelta =
            cyclesWithDelta.length > 0
                ? cyclesWithDelta.reduce((sum, c) => sum + (c.delta_total_pct ?? 0), 0) / cyclesWithDelta.length
                : 0;

        return {
            totalCycles: filteredCycles.length,
            activeCycles: active,
            totalConsumedUsd: totalUsedUsd,
            totalConsumedCny: totalUsedUsd * rate,
            totalCheckpoints,
            avgDeltaPct: avgDelta,
        };
    }, [allCycles.length, filteredCycles, data?.usd_to_cny_rate]);

    const chartCycles = useMemo(() => {
        return [...filteredCycles].slice(0, 10).reverse();
    }, [filteredCycles]);

    const formatTime = (isoString?: string) => {
        if (!isoString) return '—';
        try {
            const d = new Date(isoString);
            return d.toLocaleString(isZh ? 'zh-CN' : 'en-US', {
                month: 'numeric',
                day: 'numeric',
                hour: '2-digit',
                minute: '2-digit',
            });
        } catch {
            return isoString;
        }
    };

    const formatCountdownClock = (secs: number) => {
        const m = Math.floor(secs / 60);
        const s = secs % 60;
        return `${String(m).padStart(2, '0')}:${String(s).padStart(2, '0')}`;
    };

    if (!isOpen) return null;

    const syncedTimeStr = valuationResp?.calculated_at
        ? new Date(
              valuationResp.calculated_at > 1e12
                  ? valuationResp.calculated_at
                  : valuationResp.calculated_at * 1000
          ).toLocaleString(isZh ? 'zh-CN' : 'en-US', {
              month: '2-digit',
              day: '2-digit',
              hour: '2-digit',
              minute: '2-digit',
          })
        : '—';

    const checkpointTotalForMeter = activeMeterAccount?.total_checkpoints ?? metrics.totalCheckpoints;
    const slopeTotalForMeter = activeMeterAccount?.total_slope_samples ?? 0;

    return createPortal(
        <div
            className="modal modal-open z-[9999] flex items-center justify-center bg-black/60 backdrop-blur-sm"
            style={{ position: 'fixed', top: 0, left: 0, right: 0, bottom: 0 }}
        >
            {/* Draggable Top Region */}
            <div data-tauri-drag-region className="fixed top-0 left-0 right-0 h-8 z-[1]" />

            {/* Click outside to close */}
            <div className="absolute inset-0 z-[0]" onClick={onClose} />

            <div
                role="dialog"
                aria-modal="true"
                className="bg-white dark:bg-base-100 text-gray-900 dark:text-base-content rounded-2xl shadow-2xl w-full max-w-5xl p-5 md:p-6 relative z-[10] m-4 max-h-[94vh] flex flex-col border border-gray-200 dark:border-white/10"
            >
                {/* 1. 顶部主栏 */}
                <div className="flex flex-wrap items-start justify-between gap-3 pb-3 border-b border-gray-100 dark:border-white/10 shrink-0">
                    <div>
                        <div className="flex flex-wrap items-center gap-2">
                            <span
                                className={cn(
                                    'w-2.5 h-2.5 rounded-full shrink-0',
                                    soloRemainingSecs > 0
                                        ? 'bg-indigo-500 animate-pulse'
                                        : 'bg-emerald-500'
                                )}
                            />
                            <h3 className="font-bold text-lg text-gray-900 dark:text-white flex items-center gap-2">
                                <Gauge className="w-5 h-5 text-blue-600 dark:text-blue-400" />
                                <span>
                                    {activeTab === 'meter'
                                        ? 'Quota Meter'
                                        : isZh
                                        ? '周期额度变化与消耗统计'
                                        : 'Quota Cycle History & Analytics'}
                                </span>
                            </h3>
                            {activeMeterAccount?.subscription_tier && (
                                <span className="text-[11px] px-2.5 py-0.5 rounded-full bg-gray-100 dark:bg-white/10 text-gray-700 dark:text-gray-200 font-semibold">
                                    {formatTierDisplay(activeMeterAccount.subscription_tier)}
                                </span>
                            )}
                            <span
                                className={cn(
                                    'text-[11px] px-2.5 py-0.5 rounded-full font-medium border',
                                    soloRemainingSecs > 0
                                        ? 'bg-indigo-50 dark:bg-indigo-950/50 text-indigo-600 dark:text-indigo-300 border-indigo-200 dark:border-indigo-700/60'
                                        : 'bg-emerald-50 dark:bg-emerald-950/40 text-emerald-700 dark:text-emerald-300 border-emerald-200/70 dark:border-emerald-800/50'
                                )}
                            >
                                {soloRemainingSecs > 0
                                    ? isZh
                                        ? `独享校准 ${formatCountdownClock(soloRemainingSecs)}`
                                        : `Solo ${formatCountdownClock(soloRemainingSecs)}`
                                    : !activeIsShared
                                    ? isZh
                                        ? '个人独享模式'
                                        : 'Personal Solo'
                                    : isZh
                                    ? '家庭共享检测'
                                    : 'Family Shared'}
                            </span>
                            {activeMeterAccount?.shared_family_peers &&
                                activeMeterAccount.shared_family_peers.length > 0 && (
                                    <span
                                        className="text-[11px] px-2 py-0.5 rounded-full bg-amber-50 dark:bg-amber-950/40 text-amber-700 dark:text-amber-300 border border-amber-200/70 dark:border-amber-800/50 flex items-center gap-1"
                                        title={
                                            isZh
                                                ? `已自动识别同家庭组共享池关联账号: ${activeMeterAccount.shared_family_peers
                                                      .map(e => maskEmail(e, privacyMode))
                                                      .join(', ')}`
                                                : `Linked shared family pool: ${activeMeterAccount.shared_family_peers
                                                      .map(e => maskEmail(e, privacyMode))
                                                      .join(', ')}`
                                        }
                                    >
                                        <Users className="w-3 h-3" />
                                        {isZh
                                            ? `同家庭池 (${activeMeterAccount.shared_family_peers.length + 1})`
                                            : `Shared Family (${activeMeterAccount.shared_family_peers.length + 1})`}
                                    </span>
                                )}
                        </div>
                        <p className="text-xs text-gray-500 dark:text-gray-400 mt-1">
                            {activeTab === 'meter'
                                ? isZh
                                    ? `上次同步 ${syncedTimeStr}  |  快照 ${checkpointTotalForMeter} 点  |  区间样本 ${slopeTotalForMeter} 条`
                                    : `Synced ${syncedTimeStr}  |  Snapshots ${checkpointTotalForMeter}  |  Samples ${slopeTotalForMeter}`
                                : isZh
                                ? '自动记录账号在各重置周期内的起始余量、实际消耗幅度、检查点采样与环比变化'
                                : 'Tracks initial quota, real usage deltas, checkpoints, and cycle-over-cycle changes'}
                        </p>
                    </div>

                    <div className="flex flex-wrap items-center gap-2">
                        {valuationAccounts.length > 1 && (
                            <select
                                value={activeMeterAccount?.account_id || ''}
                                onChange={e => {
                                    setMeterAccountId(e.target.value);
                                    if (activeTab === 'cycles') {
                                        setSelectedAccount(e.target.value);
                                    }
                                }}
                                className="h-8 px-2.5 rounded-xl text-xs bg-gray-100 dark:bg-base-200 border border-gray-200 dark:border-white/10 font-medium text-gray-800 dark:text-gray-200"
                            >
                                {valuationAccounts.map(acc => (
                                    <option key={acc.account_id} value={acc.account_id}>
                                        {maskEmail(acc.email, privacyMode)}
                                    </option>
                                ))}
                            </select>
                        )}

                        {activeMeterAccount && activeIsShared && (
                            <button
                                type="button"
                                onClick={() => void handleToggleSoloCalibration()}
                                disabled={soloBusy}
                                className={cn(
                                    'h-8 px-3 rounded-xl text-xs font-semibold border transition-all flex items-center gap-1.5',
                                    soloRemainingSecs > 0
                                        ? 'bg-indigo-600 text-white border-indigo-600 hover:bg-indigo-700'
                                        : 'bg-white dark:bg-base-200 text-gray-800 dark:text-gray-200 border-gray-200 dark:border-white/15 hover:bg-gray-50 dark:hover:bg-white/10'
                                )}
                            >
                                {soloRemainingSecs > 0 ? (
                                    <>
                                        <Square className="w-3 h-3 fill-current" />
                                        <span>
                                            {isZh
                                                ? `结束独享校准 (${formatCountdownClock(soloRemainingSecs)})`
                                                : `Stop Solo (${formatCountdownClock(soloRemainingSecs)})`}
                                        </span>
                                    </>
                                ) : (
                                    <>
                                        <Play className="w-3 h-3" />
                                        <span>{isZh ? '开始独享校准' : 'Solo Calibrate'}</span>
                                    </>
                                )}
                            </button>
                        )}

                        <button
                            type="button"
                            onClick={() => void handleLiveRefresh()}
                            disabled={loading || refreshingCloud}
                            className="h-8 px-3 rounded-xl text-xs font-semibold bg-blue-600 hover:bg-blue-700 text-white transition-colors flex items-center gap-1.5 shadow-xs disabled:opacity-60"
                            title={isZh ? '刷新配额与本地账本' : 'Refresh quota and local ledger'}
                        >
                            <RefreshCw
                                className={cn('w-3.5 h-3.5', (loading || refreshingCloud) && 'animate-spin')}
                            />
                            <span>{isZh ? '刷新' : 'Refresh'}</span>
                        </button>

                        <button
                            type="button"
                            onClick={onClose}
                            className="p-1.5 rounded-xl text-gray-400 hover:text-gray-700 dark:hover:text-gray-200 hover:bg-gray-100 dark:hover:bg-white/10 transition-colors"
                        >
                            <X className="w-5 h-5" />
                        </button>
                    </div>
                </div>

                {/* 2. 顶部三标签页切换栏 */}
                <div className="flex items-center gap-6 border-b border-gray-100 dark:border-white/10 pt-2 shrink-0 text-xs font-semibold">
                    {[
                        {
                            id: 'meter' as const,
                            label: isZh ? '4 池总览' : '4-Pool Overview',
                            icon: Gauge,
                        },
                        {
                            id: 'cycles' as const,
                            label: isZh ? '本机 Token 账本与周期流水' : 'Token Ledger & Cycles',
                            icon: Activity,
                        },
                        {
                            id: 'calibration' as const,
                            label: isZh ? '校准与设置' : 'Calibration & Settings',
                            icon: Sliders,
                        },
                    ].map(tab => {
                        const Icon = tab.icon;
                        const active = activeTab === tab.id;
                        return (
                            <button
                                key={tab.id}
                                type="button"
                                data-testid={`quota-meter-tab-${tab.id}`}
                                onClick={() => setActiveTab(tab.id)}
                                className={cn(
                                    'pb-2.5 flex items-center gap-1.5 border-b-2 transition-colors',
                                    active
                                        ? 'border-blue-600 text-blue-600 dark:border-blue-400 dark:text-blue-400'
                                        : 'border-transparent text-gray-500 hover:text-gray-800 dark:text-gray-400 dark:hover:text-gray-200'
                                )}
                            >
                                <Icon className="w-3.5 h-3.5" />
                                <span>{tab.label}</span>
                            </button>
                        );
                    })}
                </div>

                {/* ==================== TAB 1: 4 池总览 (Quota Meter) ==================== */}
                {activeTab === 'meter' && (
                    <div className="flex-1 overflow-y-auto min-h-0 pt-3 pr-1 space-y-3">
                        {/* 图例：Pro 个人独享仅展示本机已用与剩余；Ultra 共享展示四色拆分 */}
                        <div className="flex flex-wrap items-center gap-4 text-xs text-gray-600 dark:text-gray-300 px-0.5">
                            <span className="inline-flex items-center gap-1.5">
                                <i className="w-2.5 h-2.5 rounded-xs bg-blue-600 inline-block" />
                                {!activeIsShared
                                    ? isZh
                                        ? '本机已用进度'
                                        : 'Local Used'
                                    : isZh
                                    ? '本机估算消耗'
                                    : 'This Device (Est.)'}
                            </span>
                            {activeIsShared && (
                                <>
                                    <span className="inline-flex items-center gap-1.5">
                                        <i className="w-2.5 h-2.5 rounded-xs bg-amber-500 inline-block" />
                                        {isZh ? '家庭组他人消耗' : 'Family / Others'}
                                    </span>
                                    <span className="inline-flex items-center gap-1.5">
                                        <i
                                            className="w-2.5 h-2.5 rounded-xs inline-block border border-slate-300 dark:border-slate-600"
                                            style={{
                                                background:
                                                    'repeating-linear-gradient(-45deg, #94a3b8, #94a3b8 2px, #cbd5e1 2px, #cbd5e1 4px)',
                                            }}
                                        />
                                        {isZh ? '待校准混合已用' : 'Uncalibrated Mixed'}
                                    </span>
                                </>
                            )}
                            <span className="inline-flex items-center gap-1.5">
                                <i className="w-2.5 h-2.5 rounded-xs bg-gray-200 dark:bg-white/15 inline-block" />
                                {isZh ? '池子剩余' : 'Pool Remaining'}
                            </span>
                            {!activeIsShared && (
                                <span className="text-[11px] text-emerald-600 dark:text-emerald-400">
                                    {isZh
                                        ? '同档位独享账号自动联合均值标定上限'
                                        : 'Same-tier solo accounts auto-average pool cap'}
                                </span>
                            )}
                        </div>

                        {!activeMeterAccount ? (
                            <div className="flex flex-col items-center justify-center py-12 text-gray-400 text-sm">
                                {loading
                                    ? isZh
                                        ? '正在读取 4 池配额与本地账本…'
                                        : 'Loading 4-pool quota meter…'
                                    : isZh
                                    ? '暂无可分析的账号配额数据'
                                    : 'No account quota data available'}
                            </div>
                        ) : (
                            <div className="grid grid-cols-1 md:grid-cols-2 gap-3.5">
                                {fourPoolCards.map(slot => {
                                    const b = slot.bucket;
                                    const attr = b?.attribution;
                                    const remFrac = b ? Math.max(0, Math.min(1, b.remaining_fraction)) : 1;
                                    const remPct = Number((remFrac * 100).toFixed(1));
                                    const totalUsedPct = Number(((1 - remFrac) * 100).toFixed(1));

                                    const localPct =
                                        attr?.local_used_fraction != null
                                            ? Number((attr.local_used_fraction * 100).toFixed(1))
                                            : totalUsedPct === 0
                                            ? 0
                                            : null;
                                    const localMinPct =
                                        attr?.local_used_min_fraction != null
                                            ? Number((attr.local_used_min_fraction * 100).toFixed(1))
                                            : null;
                                    const localMaxPct =
                                        attr?.local_used_max_fraction != null
                                            ? Number((attr.local_used_max_fraction * 100).toFixed(1))
                                            : null;
                                    const extPct =
                                        attr?.external_used_fraction != null
                                            ? Number((attr.external_used_fraction * 100).toFixed(1))
                                            : totalUsedPct === 0
                                            ? 0
                                            : null;
                                    const uncalPct =
                                        attr != null
                                            ? Number((attr.uncalibrated_mixed_fraction * 100).toFixed(1))
                                            : localPct == null && totalUsedPct > 0
                                            ? totalUsedPct
                                            : 0;
                                    const sharePct =
                                        attr?.local_share_of_used != null
                                            ? Math.round(attr.local_share_of_used * 100)
                                            : totalUsedPct === 0
                                            ? 0
                                            : null;

                                    const state = attr?.state || (totalUsedPct === 0 ? 'uncalibrated' : 'uncalibrated');
                                    const sampleN = attr?.sample_count ?? 0;

                                    const parsedReset = parseFlexibleDate(b?.reset_time);
                                    const resetDesc = !b
                                        ? isZh
                                            ? '尚未获取池配额'
                                            : 'Not reported yet'
                                        : parsedReset && parsedReset.getTime() > Date.now()
                                        ? isZh
                                            ? `${formatTimeRemaining(b.reset_time)}后刷新`
                                            : `Refreshes in ${formatTimeRemaining(b.reset_time)}`
                                        : isZh
                                        ? '即将重置后刷新'
                                        : 'Reset due';

                                    const inTok = attr?.input_tokens ?? 0;
                                    const cacheTok = attr?.cached_tokens ?? 0;
                                    const outTok = attr?.output_tokens ?? 0;
                                    const reqCount = attr?.request_count ?? 0;
                                    const cacheHitPct =
                                        inTok + cacheTok > 0
                                            ? Math.round((cacheTok / (inTok + cacheTok)) * 100)
                                            : 0;
                                    const localUnits = attr?.local_used_u ?? b?.used_usd ?? 0;
                                    const capU = attr?.estimated_pool_capacity_u ?? b?.estimated_total_usd ?? null;
                                    const stepPct = Number((((attr?.step_fraction ?? 0.001) * 100)).toFixed(1));

                                    const burnRatePctHr =
                                        b?.external_burn_rate_per_hour != null
                                            ? Math.round(b.external_burn_rate_per_hour * 100)
                                            : null;

                                    return (
                                        <div
                                            key={slot.key}
                                            data-testid={`pool-meter-card-${slot.key}`}
                                            className="rounded-2xl border border-gray-200/90 dark:border-white/10 bg-white dark:bg-white/[0.02] p-4 shadow-xs flex flex-col justify-between gap-3"
                                        >
                                            {/* Card Top Header */}
                                            <div>
                                                <div className="flex items-center justify-between gap-2">
                                                    <h4 className="font-bold text-[15px] text-gray-900 dark:text-white">
                                                        {isZh ? slot.zhTitle : slot.enTitle}
                                                    </h4>
                                                    <span
                                                        className={cn(
                                                            'text-[11px] px-2.5 py-0.5 rounded-full font-semibold',
                                                            state === 'converged'
                                                                ? 'bg-emerald-50 dark:bg-emerald-950/50 text-emerald-700 dark:text-emerald-300'
                                                                : state === 'solo_active'
                                                                ? 'bg-indigo-50 dark:bg-indigo-950/50 text-indigo-700 dark:text-indigo-300'
                                                                : state === 'calibrating'
                                                                ? 'bg-sky-50 dark:bg-sky-950/50 text-sky-700 dark:text-sky-300'
                                                                : 'bg-gray-100 dark:bg-white/10 text-gray-500 dark:text-gray-400'
                                                        )}
                                                    >
                                                        {state === 'converged'
                                                            ? isZh
                                                                ? `精确收敛 (n=${sampleN})`
                                                                : `Converged (n=${sampleN})`
                                                            : state === 'solo_active'
                                                            ? isZh
                                                                ? `独享校准中 (n=${sampleN})`
                                                                : `Solo Active (n=${sampleN})`
                                                            : state === 'calibrating'
                                                            ? isZh
                                                                ? `校准收敛中 (n=${sampleN})`
                                                                : `Calibrating (n=${sampleN})`
                                                            : isZh
                                                            ? '待校准'
                                                            : 'Uncalibrated'}
                                                    </span>
                                                </div>

                                                <div className="mt-0.5 flex flex-wrap items-center justify-between gap-1 text-xs text-gray-500 dark:text-gray-400">
                                                    <span>
                                                        {isZh
                                                            ? `剩余 ${remPct.toFixed(1)}%  |  ${resetDesc}`
                                                            : `${remPct.toFixed(1)}% left  |  ${resetDesc}`}
                                                    </span>
                                                    {burnRatePctHr != null && burnRatePctHr >= 10 && (
                                                        <span className="inline-flex items-center gap-1 text-[11px] text-amber-600 dark:text-amber-400 font-medium">
                                                            <Flame className="w-3 h-3" />
                                                            {isZh
                                                                ? `他人速耗 ~${burnRatePctHr}%/h`
                                                                : `Ext burn ~${burnRatePctHr}%/h`}
                                                        </span>
                                                    )}
                                                </div>

                                                {/* Usage-first Stacked Bar (0% when unused) */}
                                                <div className="mt-2.5 h-2.5 w-full rounded-full bg-gray-100 dark:bg-white/10 overflow-hidden flex">
                                                    {!activeIsShared ? (
                                                        totalUsedPct > 0.05 && (
                                                            <div
                                                                className="h-full bg-blue-600 transition-all duration-300"
                                                                style={{ width: `${Math.min(100, totalUsedPct)}%` }}
                                                                title={isZh ? `本机已用: ${totalUsedPct.toFixed(1)}%` : `Local used: ${totalUsedPct.toFixed(1)}%`}
                                                            />
                                                        )
                                                    ) : (
                                                        <>
                                                            {(localPct ?? 0) > 0 && (
                                                                <div
                                                                    className="h-full bg-blue-600 transition-all duration-300"
                                                                    style={{ width: `${Math.min(100, localPct ?? 0)}%` }}
                                                                    title={isZh ? `本机估算消耗: ${localPct}%` : `Local: ${localPct}%`}
                                                                />
                                                            )}
                                                            {(extPct ?? 0) > 0 && (
                                                                <div
                                                                    className="h-full bg-amber-500 transition-all duration-300"
                                                                    style={{
                                                                        width: `${Math.min(
                                                                            Math.max(0, 100 - (localPct ?? 0)),
                                                                            extPct ?? 0
                                                                        )}%`,
                                                                    }}
                                                                    title={isZh ? `家庭组他人消耗: ${extPct}%` : `Family/Others: ${extPct}%`}
                                                                />
                                                            )}
                                                            {uncalPct > 0 && (
                                                                <div
                                                                    className="h-full transition-all duration-300"
                                                                    style={{
                                                                        width: `${Math.min(
                                                                            Math.max(0, 100 - (localPct ?? 0) - (extPct ?? 0)),
                                                                            uncalPct
                                                                        )}%`,
                                                                        background:
                                                                            'repeating-linear-gradient(-45deg, #94a3b8, #94a3b8 5px, #cbd5e1 5px, #cbd5e1 10px)',
                                                                    }}
                                                                    title={isZh ? `待校准混合已用: ${uncalPct}%` : `Uncalibrated mixed: ${uncalPct}%`}
                                                                />
                                                            )}
                                                        </>
                                                    )}
                                                </div>
                                            </div>

                                            {/* 3-Column KPI Grid */}
                                            {!activeIsShared ? (
                                                <div className="grid grid-cols-3 gap-2 pt-0.5">
                                                    <div>
                                                        <div className="text-[11px] text-gray-500 dark:text-gray-400">
                                                            {isZh ? '本机已用进度' : 'Local Used'}
                                                        </div>
                                                        <div className="mt-0.5 text-lg font-bold font-mono text-blue-600 dark:text-blue-400">
                                                            {`${totalUsedPct.toFixed(1)}%`}
                                                        </div>
                                                        <div className="text-[11px] text-gray-400 dark:text-gray-500 truncate">
                                                            {isZh ? `本窗口 ${reqCount} 次调用` : `${reqCount} local calls`}
                                                        </div>
                                                    </div>
                                                    <div>
                                                        <div className="text-[11px] text-gray-500 dark:text-gray-400">
                                                            {isZh ? '本机等价消耗' : 'Local Equiv Cost'}
                                                        </div>
                                                        <div className="mt-0.5 text-lg font-bold font-mono text-gray-900 dark:text-white">
                                                            {formatUnits(localUnits)}
                                                        </div>
                                                        <div className="text-[11px] text-gray-400 dark:text-gray-500 truncate">
                                                            {isZh
                                                                ? `等效 ${formatCompactTokens(b?.used_tokens ?? 0)}`
                                                                : `Equiv ${formatCompactTokens(b?.used_tokens ?? 0)}`}
                                                        </div>
                                                    </div>
                                                    <div>
                                                        <div className="text-[11px] text-gray-500 dark:text-gray-400">
                                                            {isZh ? '剩余可用估值' : 'Est. Remaining'}
                                                        </div>
                                                        <div className="mt-0.5 text-lg font-bold font-mono text-emerald-600 dark:text-emerald-400">
                                                            {b?.estimated_remaining_usd != null
                                                                ? formatUnits(b.estimated_remaining_usd)
                                                                : '—'}
                                                        </div>
                                                        <div className="text-[11px] text-gray-400 dark:text-gray-500 truncate">
                                                            {isZh ? `剩余 ${remPct.toFixed(1)}%` : `${remPct.toFixed(1)}% left`}
                                                        </div>
                                                    </div>
                                                </div>
                                            ) : (
                                                <div className="grid grid-cols-3 gap-2 pt-0.5">
                                                    {/* Col 1: 本机占总池子 */}
                                                    <div>
                                                        <div className="text-[11px] text-gray-500 dark:text-gray-400">
                                                            {isZh ? '本机占总池子' : 'This Device'}
                                                        </div>
                                                        <div className="mt-0.5 text-lg font-bold font-mono text-blue-600 dark:text-blue-400">
                                                            {localPct != null
                                                                ? `${localPct.toFixed(1)}%`
                                                                : isZh
                                                                ? '待校准'
                                                                : 'Pending'}
                                                        </div>
                                                        <div className="text-[11px] text-gray-400 dark:text-gray-500 truncate">
                                                            {localPct == null
                                                                ? isZh
                                                                    ? `${reqCount} 次调用待定标`
                                                                    : `${reqCount} calls pending`
                                                                : reqCount === 0
                                                                ? isZh
                                                                    ? '本窗口本机 0 次调用'
                                                                    : '0 local calls in window'
                                                                : localMinPct != null &&
                                                                  localMaxPct != null &&
                                                                  Math.abs(localMaxPct - localMinPct) >= 0.2
                                                                ? isZh
                                                                    ? `区间 ${localMinPct.toFixed(1)}%–${localMaxPct.toFixed(1)}%`
                                                                    : `Range ${localMinPct.toFixed(1)}%–${localMaxPct.toFixed(1)}%`
                                                                : sharePct != null
                                                                ? isZh
                                                                    ? `占全组已用 ${sharePct}%`
                                                                    : `${sharePct}% of total used`
                                                                : '—'}
                                                        </div>
                                                    </div>

                                                    {/* Col 2: 家庭组他人 */}
                                                    <div>
                                                        <div className="text-[11px] text-gray-500 dark:text-gray-400">
                                                            {isZh ? '家庭组他人' : 'Family / Others'}
                                                        </div>
                                                        <div className="mt-0.5 text-lg font-bold font-mono text-amber-500 dark:text-amber-400">
                                                            {extPct != null
                                                                ? `${localPct == null && extPct > 0 ? '≥' : ''}${extPct.toFixed(1)}%`
                                                                : isZh
                                                                ? '待校准'
                                                                : 'Pending'}
                                                        </div>
                                                        <div className="text-[11px] text-gray-400 dark:text-gray-500 truncate">
                                                            {isZh
                                                                ? `全组已用 ${totalUsedPct.toFixed(1)}%`
                                                                : `Total used ${totalUsedPct.toFixed(1)}%`}
                                                        </div>
                                                    </div>

                                                    {/* Col 3: 本机份额 */}
                                                    <div>
                                                        <div className="text-[11px] text-gray-500 dark:text-gray-400">
                                                            {isZh ? '本机份额' : 'My Share'}
                                                        </div>
                                                        <div className="mt-0.5 text-lg font-bold font-mono text-gray-900 dark:text-white">
                                                            {sharePct != null
                                                                ? `${sharePct}%`
                                                                : isZh
                                                                ? '待校准'
                                                                : 'Pending'}
                                                        </div>
                                                        <div className="text-[11px] text-gray-400 dark:text-gray-500 font-mono truncate">
                                                            {isZh
                                                                ? `${reqCount} 次 | ${formatUnits(localUnits)}`
                                                                : `${reqCount} req | ${formatUnits(localUnits)}`}
                                                        </div>
                                                    </div>
                                                </div>
                                            )}

                                            {/* Card Footer */}
                                            <div className="pt-2 border-t border-gray-100 dark:border-white/10 flex flex-wrap items-center justify-between gap-2 text-[11px] font-mono text-gray-500 dark:text-gray-400">
                                                <span>
                                                    {`In ${formatCompactTokens(inTok)}  |  Cache ${formatCompactTokens(cacheTok)} (${cacheHitPct}%)  |  Out ${formatCompactTokens(outTok)}`}
                                                </span>
                                                <span className="text-gray-600 dark:text-gray-300 font-semibold">
                                                    {capU != null && (state === 'converged' || state === 'calibrating')
                                                        ? isZh
                                                            ? `估算100%池≈${formatCapacityUnits(capU)}`
                                                            : `Est. 100%≈${formatCapacityUnits(capU)}`
                                                        : isZh
                                                        ? `步长≈${stepPct}%`
                                                        : `Step≈${stepPct}%`}
                                                </span>
                                            </div>
                                        </div>
                                    );
                                })}
                            </div>
                        )}
                    </div>
                )}

                {/* ==================== TAB 2: 本机账本与周期历史流水 ==================== */}
                {activeTab === 'cycles' && (
                    <div className="flex-1 overflow-hidden min-h-0 flex flex-col pt-3">
                        {/* 4 张统计汇总卡 */}
                        <div className="grid grid-cols-2 md:grid-cols-4 gap-3 mb-3 shrink-0">
                            <div className="p-3 rounded-xl bg-gray-50/80 dark:bg-white/[0.03] border border-gray-200/70 dark:border-white/[0.08]">
                                <div className="flex items-center justify-between text-xs text-gray-500 dark:text-gray-400">
                                    <span>{isZh ? '监控周期数' : 'Monitored Cycles'}</span>
                                    <Calendar className="w-4 h-4 text-sky-500" />
                                </div>
                                <div className="mt-1.5 flex items-baseline gap-1.5">
                                    <span className="text-xl font-bold font-mono text-gray-900 dark:text-white">
                                        {metrics.totalCycles}
                                    </span>
                                    <span className="text-xs text-gray-400">
                                        ({isZh ? `活跃 ${metrics.activeCycles}` : `Active ${metrics.activeCycles}`})
                                    </span>
                                </div>
                            </div>

                            <div className="p-3 rounded-xl bg-gray-50/80 dark:bg-white/[0.03] border border-gray-200/70 dark:border-white/[0.08]">
                                <div className="flex items-center justify-between text-xs text-gray-500 dark:text-gray-400">
                                    <span>{isZh ? '累计周期消耗' : 'Total Consumed'}</span>
                                    <DollarSign className="w-4 h-4 text-emerald-500" />
                                </div>
                                <div className="mt-1.5 flex items-baseline gap-1.5">
                                    <span className="text-xl font-bold font-mono text-gray-900 dark:text-white">
                                        {formatCurrencyCompact(
                                            metrics.totalConsumedUsd,
                                            metrics.totalConsumedCny,
                                            currencyMode
                                        )}
                                    </span>
                                </div>
                            </div>

                            <div className="p-3 rounded-xl bg-gray-50/80 dark:bg-white/[0.03] border border-gray-200/70 dark:border-white/[0.08]">
                                <div className="flex items-center justify-between text-xs text-gray-500 dark:text-gray-400">
                                    <span>{isZh ? '平均环比变动' : 'Avg. CoC Delta'}</span>
                                    {metrics.avgDeltaPct >= 0 ? (
                                        <TrendingUp className="w-4 h-4 text-amber-500" />
                                    ) : (
                                        <TrendingDown className="w-4 h-4 text-emerald-500" />
                                    )}
                                </div>
                                <div className="mt-1.5 flex items-baseline gap-1.5">
                                    <span
                                        className={cn(
                                            'text-xl font-bold font-mono',
                                            metrics.avgDeltaPct > 0
                                                ? 'text-rose-600 dark:text-rose-400'
                                                : metrics.avgDeltaPct < 0
                                                ? 'text-emerald-600 dark:text-emerald-400'
                                                : 'text-gray-600 dark:text-gray-300'
                                        )}
                                    >
                                        {metrics.avgDeltaPct > 0
                                            ? `+${metrics.avgDeltaPct.toFixed(1)}%`
                                            : `${metrics.avgDeltaPct.toFixed(1)}%`}
                                    </span>
                                    <span className="text-xs text-gray-400">{isZh ? '跨周期基准' : 'vs prev'}</span>
                                </div>
                            </div>

                            <div className="p-3 rounded-xl bg-gray-50/80 dark:bg-white/[0.03] border border-gray-200/70 dark:border-white/[0.08]">
                                <div className="flex items-center justify-between text-xs text-gray-500 dark:text-gray-400">
                                    <span>{isZh ? '有效检查点' : 'Checkpoints'}</span>
                                    <Layers className="w-4 h-4 text-violet-500" />
                                </div>
                                <div className="mt-1.5 flex items-baseline gap-1.5">
                                    <span className="text-xl font-bold font-mono text-gray-900 dark:text-white">
                                        {metrics.totalCheckpoints}
                                    </span>
                                    <span className="text-xs text-gray-400">
                                        {isZh ? '游程去重' : 'RLE Filtered'}
                                    </span>
                                </div>
                            </div>
                        </div>

                        {/* 近期周期消耗柱状图 */}
                        {chartCycles.length > 0 && (
                            <div className="p-3 mb-3 rounded-xl bg-gray-50/60 dark:bg-white/[0.02] border border-gray-200/60 dark:border-white/[0.06] shrink-0">
                                <div className="flex items-center justify-between text-xs font-semibold text-gray-700 dark:text-gray-300 mb-2">
                                    <span className="flex items-center gap-1.5">
                                        <BarChart3 className="w-3.5 h-3.5 text-indigo-500" />
                                        {isZh ? '近期周期消耗深度对比图' : 'Recent Cycle Consumption Trend'}
                                    </span>
                                    <span className="text-[10px] text-gray-400 font-normal">
                                        {isZh ? '柱高代表周期内已消耗额度占比 (%)' : 'Bar height shows consumed fraction (%)'}
                                    </span>
                                </div>
                                <div className="h-20 flex items-end gap-2 pt-2 px-1">
                                    {chartCycles.map(cycle => {
                                        const consumedPct = Math.round(cycle.consumed_fraction * 100);
                                        const barHeight = Math.max(8, Math.min(100, consumedPct));
                                        const rate = data?.usd_to_cny_rate || 7.2;
                                        const costStr =
                                            cycle.used_usd != null && cycle.used_usd > 0
                                                ? formatCurrencyCompact(cycle.used_usd, cycle.used_usd * rate, currencyMode)
                                                : '0';

                                        return (
                                            <div
                                                key={cycle.row_key}
                                                className="flex-1 flex flex-col items-center gap-1 group relative h-full justify-end"
                                                title={`${cycle.email ? `${maskEmail(cycle.email, privacyMode)}\n` : ''}${formatPoolLabel(cycle.pool)} (${cycle.window === 'weekly' ? (isZh ? '周配额' : 'Weekly') : '5H'})\n${isZh ? '已消耗' : 'Consumed'}: ${consumedPct}% (${costStr})\n${formatTime(cycle.reset_time)}`}
                                            >
                                                <div className="text-[9px] font-mono text-gray-500 dark:text-gray-400 opacity-80 group-hover:opacity-100 font-semibold">
                                                    {consumedPct}%
                                                </div>
                                                <div
                                                    className="w-full bg-gray-200 dark:bg-white/10 rounded-t-md overflow-hidden flex flex-col justify-end"
                                                    style={{ height: '52px' }}
                                                >
                                                    <div
                                                        className={cn(
                                                            'w-full rounded-t-md transition-all duration-300',
                                                            consumedPct > 60
                                                                ? 'bg-rose-500 dark:bg-rose-600'
                                                                : consumedPct > 20
                                                                ? 'bg-amber-500 dark:bg-amber-600'
                                                                : 'bg-emerald-500 dark:bg-emerald-600'
                                                        )}
                                                        style={{ height: `${barHeight}%` }}
                                                    />
                                                </div>
                                                <div className="text-[8px] font-mono text-gray-400 truncate w-full text-center">
                                                    {formatPoolShort(cycle.pool)}/{cycle.window === 'weekly' ? (isZh ? '周' : 'W') : '5H'}
                                                </div>
                                            </div>
                                        );
                                    })}
                                </div>
                            </div>
                        )}

                        {/* 过滤器工具栏 */}
                        <div className="flex flex-wrap items-center justify-between gap-2.5 pb-2.5 shrink-0">
                            <div className="flex flex-wrap items-center gap-2">
                                <div className="flex items-center gap-1.5 text-xs text-gray-500">
                                    <Filter className="w-3.5 h-3.5" />
                                    <select
                                        value={selectedAccount}
                                        onChange={e => setSelectedAccount(e.target.value)}
                                        className="px-2.5 py-1 rounded-lg text-xs bg-gray-100 dark:bg-base-200 border-none font-medium text-gray-800 dark:text-gray-200 focus:ring-1 focus:ring-indigo-500"
                                    >
                                        <option value="all">{isZh ? '全部账号' : 'All Accounts'}</option>
                                        {accountsSummary.map(a => (
                                            <option key={a.account_id} value={a.account_id}>
                                                {maskEmail(a.email, privacyMode)} ({a.total_cycles})
                                            </option>
                                        ))}
                                    </select>
                                </div>

                                <div className="flex items-center gap-1 bg-gray-100 dark:bg-base-200 p-0.5 rounded-lg text-xs">
                                    {[
                                        { id: 'all', label: isZh ? '全部窗口' : 'All Windows' },
                                        { id: '5h', label: '5H' },
                                        { id: 'weekly', label: isZh ? '周配额' : 'Weekly' },
                                    ].map(item => (
                                        <button
                                            key={item.id}
                                            type="button"
                                            onClick={() => setSelectedWindow(item.id)}
                                            className={cn(
                                                'px-2 py-1 rounded-md transition-colors font-medium',
                                                selectedWindow === item.id
                                                    ? 'bg-white dark:bg-base-100 text-indigo-600 dark:text-indigo-400 shadow-sm'
                                                    : 'text-gray-500 hover:text-gray-800 dark:hover:text-gray-200'
                                            )}
                                        >
                                            {item.label}
                                        </button>
                                    ))}
                                </div>

                                <div className="flex items-center gap-1 bg-gray-100 dark:bg-base-200 p-0.5 rounded-lg text-xs">
                                    {[
                                        { id: 'all', label: isZh ? '全部池' : 'All Pools' },
                                        { id: 'gemini', label: 'Gemini' },
                                        { id: 'third_party', label: isZh ? 'Claude & GPT' : 'Claude & GPT' },
                                    ].map(item => (
                                        <button
                                            key={item.id}
                                            type="button"
                                            onClick={() => setSelectedPool(item.id)}
                                            className={cn(
                                                'px-2 py-1 rounded-md transition-colors font-medium',
                                                selectedPool === item.id
                                                    ? 'bg-white dark:bg-base-100 text-indigo-600 dark:text-indigo-400 shadow-sm'
                                                    : 'text-gray-500 hover:text-gray-800 dark:hover:text-gray-200'
                                            )}
                                        >
                                            {item.label}
                                        </button>
                                    ))}
                                </div>

                                <div className="flex items-center gap-1 bg-gray-100 dark:bg-base-200 p-0.5 rounded-lg text-xs">
                                    {[
                                        { id: 'all', label: isZh ? '全部状态' : 'All' },
                                        { id: 'active', label: isZh ? '进行中' : 'Active' },
                                        { id: 'completed', label: isZh ? '已归档' : 'Archived' },
                                    ].map(item => (
                                        <button
                                            key={item.id}
                                            type="button"
                                            onClick={() => setSelectedStatus(item.id)}
                                            className={cn(
                                                'px-2 py-1 rounded-md transition-colors font-medium',
                                                selectedStatus === item.id
                                                    ? 'bg-white dark:bg-base-100 text-indigo-600 dark:text-indigo-400 shadow-sm'
                                                    : 'text-gray-500 hover:text-gray-800 dark:hover:text-gray-200'
                                            )}
                                        >
                                            {item.label}
                                        </button>
                                    ))}
                                </div>
                            </div>
                        </div>

                        {/* 周期流水表格 */}
                        <div className="flex-1 overflow-y-auto min-h-0 border border-gray-200 dark:border-white/10 rounded-xl">
                            {loading && filteredCycles.length === 0 ? (
                                <div className="flex items-center justify-center p-10 text-sm text-gray-500">
                                    <RefreshCw className="w-5 h-5 animate-spin mr-2 text-indigo-500" />
                                    {isZh ? '正在载入周期流水…' : 'Loading cycle ledger…'}
                                </div>
                            ) : error ? (
                                <div className="flex items-center justify-center p-10 text-sm text-rose-500 gap-2">
                                    <AlertCircle className="w-5 h-5" />
                                    <span>{error}</span>
                                </div>
                            ) : filteredCycles.length === 0 ? (
                                <div className="flex flex-col items-center justify-center p-10 text-center text-gray-400">
                                    <Activity className="w-10 h-10 stroke-1 mb-2 opacity-50" />
                                    <p className="text-sm font-medium text-gray-600 dark:text-gray-300">
                                        {isZh ? '暂无周期历史记录' : 'No cycle history yet'}
                                    </p>
                                    <p className="text-xs text-gray-400 mt-1 max-w-sm">
                                        {isZh
                                            ? '系统已自动建立周期账本，刷新配额或产生模型调用后即可看到完整变动。'
                                            : 'The ledger will automatically capture quota changes after refreshing or consuming quota.'}
                                    </p>
                                </div>
                            ) : (
                                <table className="w-full text-left text-xs border-collapse">
                                    <thead className="bg-gray-50/90 dark:bg-white/[0.04] text-gray-500 dark:text-gray-400 sticky top-0 backdrop-blur-sm z-10 border-b border-gray-200 dark:border-white/10 font-semibold">
                                        <tr>
                                            <th className="py-2.5 px-3 w-8"></th>
                                            <th className="py-2.5 px-3">{isZh ? '账号' : 'Account'}</th>
                                            <th className="py-2.5 px-3">{isZh ? '配额池 / 窗口' : 'Pool / Window'}</th>
                                            <th className="py-2.5 px-3">{isZh ? '周期时段' : 'Cycle Time'}</th>
                                            <th className="py-2.5 px-3">{isZh ? '余量起始 → 最新' : 'Quota Range'}</th>
                                            <th className="py-2.5 px-3">{isZh ? '累计消耗' : 'Consumed'}</th>
                                            <th className="py-2.5 px-3">{isZh ? '本机折算' : 'Local Cost'}</th>
                                            <th className="py-2.5 px-3">{isZh ? '环比上期' : 'vs Previous'}</th>
                                            <th className="py-2.5 px-3">{isZh ? '状态' : 'Status'}</th>
                                        </tr>
                                    </thead>
                                    <tbody className="divide-y divide-gray-100 dark:divide-white/5 font-mono text-[11px]">
                                        {filteredCycles.map(cycle => {
                                            const isExpanded = expandedCycleKey === cycle.row_key;
                                            const startPct = Number((cycle.first_observed_remaining * 100).toFixed(1));
                                            const latestPct = Number((cycle.latest_remaining * 100).toFixed(1));
                                            const consumedPct = Number((cycle.consumed_fraction * 100).toFixed(1));
                                            const deltaPct =
                                                cycle.delta_total_pct != null ? Math.round(cycle.delta_total_pct) : null;
                                            const rate = data?.usd_to_cny_rate || 7.2;
                                            const usedCny = (cycle.used_usd ?? 0) * rate;
                                            const isWeekly = cycle.window === 'weekly';

                                            return (
                                                <React.Fragment key={cycle.row_key}>
                                                    <tr
                                                        onClick={() =>
                                                            setExpandedCycleKey(isExpanded ? null : cycle.row_key)
                                                        }
                                                        className="hover:bg-gray-50/70 dark:hover:bg-white/[0.02] cursor-pointer transition-colors"
                                                    >
                                                        <td className="py-2 px-3 text-gray-400">
                                                            {cycle.checkpoints?.length > 0 ? (
                                                                isExpanded ? (
                                                                    <ChevronDown className="w-3.5 h-3.5" />
                                                                ) : (
                                                                    <ChevronRight className="w-3.5 h-3.5" />
                                                                )
                                                            ) : null}
                                                        </td>
                                                        <td className="py-2 px-3 truncate max-w-[140px] font-sans font-medium text-gray-800 dark:text-gray-200">
                                                            <span
                                                                title={
                                                                    cycle.email
                                                                        ? maskEmail(cycle.email, privacyMode)
                                                                        : cycle.account_id
                                                                }
                                                            >
                                                                {cycle.email
                                                                    ? maskEmail(cycle.email, privacyMode)
                                                                    : cycle.account_id.slice(0, 8)}
                                                            </span>
                                                            {cycle.subscription_tier && (
                                                                <span className="ml-1 text-[9px] px-1 py-0.2 rounded bg-gray-200/60 dark:bg-white/10 text-gray-500 uppercase">
                                                                    {cycle.subscription_tier}
                                                                </span>
                                                            )}
                                                        </td>
                                                        <td className="py-2 px-3">
                                                            <span className="font-semibold text-gray-700 dark:text-gray-300">
                                                                {formatPoolLabel(cycle.pool)}
                                                            </span>
                                                            <span
                                                                className={cn(
                                                                    'ml-1.5 text-[10px] px-1 py-0.2 rounded font-medium border',
                                                                    isWeekly
                                                                        ? 'bg-violet-500/10 text-violet-600 dark:text-violet-400 border-violet-500/20'
                                                                        : 'bg-sky-500/10 text-sky-600 dark:text-sky-400 border-sky-500/20'
                                                                )}
                                                            >
                                                                {isWeekly ? (isZh ? '周配额' : 'Weekly') : '5H'}
                                                            </span>
                                                        </td>
                                                        <td className="py-2 px-3 text-gray-500 dark:text-gray-400">
                                                            <span>{formatTime(cycle.start_time)}</span>
                                                            <span className="mx-1 text-gray-300 dark:text-gray-600">→</span>
                                                            <span>{formatTime(cycle.reset_time)}</span>
                                                        </td>
                                                        <td className="py-2 px-3">
                                                            <span className="text-gray-500">{startPct}%</span>
                                                            <span className="mx-1 text-gray-300 dark:text-gray-600">→</span>
                                                            <span className="font-bold text-gray-900 dark:text-white">
                                                                {latestPct}%
                                                            </span>
                                                        </td>
                                                        <td className="py-2 px-3 font-semibold text-rose-600 dark:text-rose-400">
                                                            {consumedPct > 0 ? `-${consumedPct}%` : '0%'}
                                                            {cycle.last_delta_fraction !== 0 && (
                                                                <span className="text-[10px] font-normal opacity-75 ml-1">
                                                                    (
                                                                    {cycle.last_delta_fraction < 0
                                                                        ? `↓${(Math.abs(cycle.last_delta_fraction) * 100).toFixed(1)}%`
                                                                        : `↑${(cycle.last_delta_fraction * 100).toFixed(1)}%`}
                                                                    )
                                                                </span>
                                                            )}
                                                        </td>
                                                        <td className="py-2 px-3 text-gray-800 dark:text-gray-200">
                                                            {cycle.used_usd != null && cycle.used_usd > 0
                                                                ? formatCurrencyCompact(cycle.used_usd, usedCny, currencyMode)
                                                                : '—'}
                                                        </td>
                                                        <td className="py-2 px-3">
                                                            {deltaPct != null ? (
                                                                <span
                                                                    className={cn(
                                                                        'px-1.5 py-0.5 rounded text-[10px] font-semibold border',
                                                                        deltaPct > 0
                                                                            ? 'text-rose-600 dark:text-rose-400 bg-rose-500/10 border-rose-500/20'
                                                                            : deltaPct < 0
                                                                            ? 'text-emerald-600 dark:text-emerald-400 bg-emerald-500/10 border-emerald-500/20'
                                                                            : 'text-gray-500 dark:text-gray-400 bg-gray-500/10 border-gray-500/20'
                                                                    )}
                                                                >
                                                                    {deltaPct > 0 ? `+${deltaPct}%` : `${deltaPct}%`}
                                                                </span>
                                                            ) : (
                                                                <span className="text-gray-400">—</span>
                                                            )}
                                                        </td>
                                                        <td className="py-2 px-3">
                                                            {cycle.status === 'active' ? (
                                                                <span className="px-1.5 py-0.5 rounded text-[10px] font-medium bg-emerald-50 dark:bg-emerald-950/40 text-emerald-600 dark:text-emerald-400 border border-emerald-200/50 dark:border-emerald-800/50">
                                                                    {isZh ? '进行中' : 'Active'}
                                                                </span>
                                                            ) : (
                                                                <span className="px-1.5 py-0.5 rounded text-[10px] font-medium bg-gray-100 dark:bg-white/10 text-gray-500 dark:text-gray-400">
                                                                    {isZh ? '已归档' : 'Archived'}
                                                                </span>
                                                            )}
                                                        </td>
                                                    </tr>

                                                    {isExpanded && cycle.checkpoints?.length > 0 && (
                                                        <tr className="bg-gray-50/50 dark:bg-white/[0.01]">
                                                            <td colSpan={9} className="p-3 pl-8">
                                                                <div className="text-[11px] font-sans font-medium text-gray-600 dark:text-gray-400 mb-1.5 flex items-center gap-1.5">
                                                                    <Clock className="w-3.5 h-3.5 text-indigo-500" />
                                                                    <span>
                                                                        {isZh
                                                                            ? '本周期采样检查点轨迹 (最新在前，0.1% 级步长)'
                                                                            : 'Cycle Checkpoint Timeline (0.1% step resolution)'}
                                                                    </span>
                                                                </div>
                                                                <div className="flex flex-wrap gap-2">
                                                                    {cycle.checkpoints.map((cp, idx) => {
                                                                        const timeStr = new Date(
                                                                            cp.timestamp * 1000
                                                                        ).toLocaleTimeString([], {
                                                                            hour: '2-digit',
                                                                            minute: '2-digit',
                                                                            second: '2-digit',
                                                                        });
                                                                        const remPct = (
                                                                            cp.remaining_fraction * 100
                                                                        ).toFixed(1);
                                                                        const deltaStr =
                                                                            cp.delta_fraction < 0
                                                                                ? `↓${(Math.abs(cp.delta_fraction) * 100).toFixed(1)}%`
                                                                                : `↑${(cp.delta_fraction * 100).toFixed(1)}%`;
                                                                        return (
                                                                            <div
                                                                                key={idx}
                                                                                className={cn(
                                                                                    'px-2 py-1 rounded bg-white dark:bg-base-200 border text-[10px] font-mono flex items-center gap-1.5 shadow-2xs',
                                                                                    cp.soloCalibrated
                                                                                        ? 'border-indigo-300 dark:border-indigo-700'
                                                                                        : 'border-gray-200/60 dark:border-white/10'
                                                                                )}
                                                                            >
                                                                                <span className="text-gray-400">
                                                                                    {timeStr}
                                                                                </span>
                                                                                <span className="font-bold text-gray-800 dark:text-gray-200">
                                                                                    {remPct}%
                                                                                </span>
                                                                                {cp.delta_fraction !== 0 && (
                                                                                    <span
                                                                                        className={cn(
                                                                                            'font-semibold',
                                                                                            cp.delta_fraction < 0
                                                                                                ? 'text-rose-500'
                                                                                                : 'text-emerald-500'
                                                                                        )}
                                                                                    >
                                                                                        {deltaStr}
                                                                                    </span>
                                                                                )}
                                                                                {cp.soloCalibrated && (
                                                                                    <span className="px-1 rounded bg-indigo-50 dark:bg-indigo-950/60 text-indigo-600 dark:text-indigo-300 font-sans text-[9px]">
                                                                                        {isZh ? '独享' : 'Solo'}
                                                                                    </span>
                                                                                )}
                                                                            </div>
                                                                        );
                                                                    })}
                                                                </div>
                                                            </td>
                                                        </tr>
                                                    )}
                                                </React.Fragment>
                                            );
                                        })}
                                    </tbody>
                                </table>
                            )}
                        </div>
                    </div>
                )}

                {/* ==================== TAB 3: 校准与设置 ==================== */}
                {activeTab === 'calibration' && (
                    <div className="flex-1 overflow-y-auto min-h-0 pt-3 space-y-4">
                        {/* 账号独享/共享模式切换卡片 */}
                        <div className="rounded-2xl border border-gray-200 dark:border-white/10 p-4 bg-gray-50/50 dark:bg-white/[0.02]">
                            <div className="flex flex-wrap items-center justify-between gap-3">
                                <div>
                                    <h4 className="font-bold text-sm text-gray-900 dark:text-white">
                                        {isZh ? '当前账号使用属性' : 'Account Sharing Mode'}
                                    </h4>
                                    <p className="text-xs text-gray-500 dark:text-gray-400 mt-1 max-w-2xl leading-relaxed">
                                        {isZh
                                            ? '默认“自动识别”下，Pro 账号按个人独享仅统计本机消耗并与同档位 Pro 账号联合取平均；Ultra 账号按家庭组共享池自动拆分本机与家庭组消耗。也可在此手动指定。'
                                            : 'In Auto mode, Pro accounts track local usage only and average same-tier Pro caps; Ultra accounts split local vs family group usage.'}
                                    </p>
                                </div>
                                <div className="inline-flex rounded-xl border border-gray-200 dark:border-white/10 bg-white dark:bg-base-200 p-0.5 text-xs">
                                    {(
                                        [
                                            { id: 'auto', zh: '自动识别', en: 'Auto' },
                                            { id: 'solo', zh: '个人独享', en: 'Solo Only' },
                                            { id: 'shared', zh: '家庭组共享', en: 'Shared Pool' },
                                        ] as const
                                    ).map(opt => (
                                        <button
                                            key={opt.id}
                                            type="button"
                                            disabled={!activeMeterAccount || soloBusy}
                                            onClick={() => void handleChangeSharingMode(opt.id)}
                                            className={cn(
                                                'px-3 py-1.5 rounded-lg font-medium transition-colors',
                                                activeSharingMode === opt.id
                                                    ? 'bg-blue-600 text-white'
                                                    : 'text-gray-600 dark:text-gray-300 hover:bg-gray-100 dark:hover:bg-white/10'
                                            )}
                                        >
                                            {isZh ? opt.zh : opt.en}
                                        </button>
                                    ))}
                                </div>
                            </div>
                        </div>

                        {/* 独享校准模式卡片 */}
                        <div className="rounded-2xl border border-gray-200 dark:border-white/10 p-4 bg-gray-50/50 dark:bg-white/[0.02]">
                            <div className="flex flex-wrap items-center justify-between gap-3">
                                <div>
                                    <h4 className="font-bold text-sm text-gray-900 dark:text-white">
                                        {isZh ? '主动独享校准模式 (Solo Calibration)' : 'Active Solo Calibration'}
                                    </h4>
                                    <p className="text-xs text-gray-500 dark:text-gray-400 mt-1 max-w-2xl leading-relaxed">
                                        {isZh
                                            ? '当你确认家庭组其他成员暂时不用 Antigravity 时开启此模式：系统将立即打点，并以每 60 秒高频轮询当前账号。只需正常对话消耗 ≥1% 配额，即可 100% 无并发污染地锁定池容量基准 (u)，立即完成精确收敛。'
                                            : 'Enable when family members are idle: snapshots quota immediately and polls every 60s. Consuming ≥1% quota locks an uncontaminated 100% pool capacity anchor (u).'}
                                    </p>
                                </div>

                                <div className="flex items-center gap-2">
                                    <select
                                        value={soloDurationMins}
                                        disabled={soloRemainingSecs > 0}
                                        onChange={e => setSoloDurationMins(Number(e.target.value))}
                                        className="h-8 px-2.5 rounded-xl text-xs bg-white dark:bg-base-200 border border-gray-200 dark:border-white/10 font-medium"
                                    >
                                        {[15, 20, 30, 60].map(m => (
                                            <option key={m} value={m}>
                                                {isZh ? `${m} 分钟` : `${m} mins`}
                                            </option>
                                        ))}
                                    </select>
                                    <button
                                        type="button"
                                        onClick={() => void handleToggleSoloCalibration()}
                                        disabled={!activeMeterAccount || soloBusy}
                                        className={cn(
                                            'h-8 px-3.5 rounded-xl text-xs font-semibold transition-colors flex items-center gap-1.5',
                                            soloRemainingSecs > 0
                                                ? 'bg-indigo-600 text-white hover:bg-indigo-700'
                                                : 'bg-blue-600 text-white hover:bg-blue-700'
                                        )}
                                    >
                                        {soloRemainingSecs > 0
                                            ? isZh
                                                ? `结束校准 (${formatCountdownClock(soloRemainingSecs)})`
                                                : `Stop (${formatCountdownClock(soloRemainingSecs)})`
                                            : isZh
                                            ? '开始独享校准'
                                            : 'Start Solo Calibration'}
                                    </button>
                                </div>
                            </div>
                        </div>

                        {/* 4 池校准样本状态与单独重置 */}
                        <div className="rounded-2xl border border-gray-200 dark:border-white/10 p-4">
                            <div className="flex items-center justify-between mb-3">
                                <div>
                                    <h4 className="font-bold text-sm text-gray-900 dark:text-white">
                                        {isZh ? '4 池斜率样本库管理' : '4-Pool Slope Sample Store'}
                                    </h4>
                                    <p className="text-xs text-gray-500 dark:text-gray-400 mt-0.5">
                                        {isZh
                                            ? '内置 0% 超额积分包拦截、周限额截断过滤与高缓存自适应权重校准；若套餐升级可清空旧样本重采。'
                                            : 'Includes 0% AI-Credit overage guard, weekly-cap clamp filter, and cache-weight adaptation.'}
                                    </p>
                                </div>
                                <button
                                    type="button"
                                    disabled={!activeMeterAccount || soloBusy}
                                    onClick={() => void handleResetCalibration()}
                                    className="h-8 px-3 rounded-xl text-xs font-medium border border-rose-200 dark:border-rose-800/50 text-rose-600 dark:text-rose-400 hover:bg-rose-50 dark:hover:bg-rose-950/30 flex items-center gap-1.5"
                                >
                                    <RotateCcw className="w-3.5 h-3.5" />
                                    {isZh ? '清空此账号全部样本' : 'Reset All Samples'}
                                </button>
                            </div>

                            <div className="grid grid-cols-1 md:grid-cols-2 gap-2.5">
                                {fourPoolCards.map(slot => {
                                    const attr = slot.bucket?.attribution;
                                    const poolParam = slot.pool === 'third_party' ? '3p' : 'gemini';
                                    return (
                                        <div
                                            key={slot.key}
                                            className="p-3 rounded-xl bg-gray-50/70 dark:bg-white/[0.03] border border-gray-200/60 dark:border-white/10 flex items-center justify-between gap-2"
                                        >
                                            <div>
                                                <div className="font-semibold text-xs text-gray-800 dark:text-gray-200">
                                                    {isZh ? slot.zhTitle : slot.enTitle}
                                                </div>
                                                <div className="text-[11px] text-gray-500 dark:text-gray-400 font-mono mt-0.5">
                                                    {isZh
                                                        ? `样本 n=${attr?.sample_count ?? 0} (独享 ${attr?.solo_sample_count ?? 0})  |  100%池≈${formatCapacityUnits(attr?.estimated_pool_capacity_u)}`
                                                        : `n=${attr?.sample_count ?? 0} (solo ${attr?.solo_sample_count ?? 0})  |  Cap≈${formatCapacityUnits(attr?.estimated_pool_capacity_u)}`}
                                                </div>
                                            </div>
                                            <button
                                                type="button"
                                                disabled={soloBusy || (attr?.sample_count ?? 0) === 0}
                                                onClick={() => void handleResetCalibration(poolParam, slot.window)}
                                                className="px-2.5 py-1 rounded-lg text-[11px] border border-gray-200 dark:border-white/10 text-gray-600 dark:text-gray-300 hover:bg-white dark:hover:bg-white/10 disabled:opacity-40"
                                            >
                                                {isZh ? '重置' : 'Reset'}
                                            </button>
                                        </div>
                                    );
                                })}
                            </div>
                        </div>
                    </div>
                )}

                {/* 6. Footer */}
                <div className="flex items-center justify-between pt-3 mt-2 border-t border-gray-100 dark:border-white/10 shrink-0 text-xs text-gray-400">
                    <div>
                        {activeTab === 'meter'
                            ? isZh
                                ? '基于本地只读 SQLite 账本与下包络快照差分推算  |  绝不上传任何对话或凭据'
                                : 'Computed locally via read-only SQLite ledger & lower-envelope snapshot diffs'
                            : isZh
                            ? `共计 ${filteredCycles.length} 条周期记录  |  纯本地私密存储`
                            : `${filteredCycles.length} records  |  Private local storage`}
                    </div>
                    <button
                        type="button"
                        onClick={onClose}
                        className="px-4 py-2 bg-gray-100 dark:bg-base-200 text-gray-700 dark:text-gray-300 font-medium rounded-xl hover:bg-gray-200 dark:hover:bg-base-300 transition-colors"
                    >
                        {isZh ? '关闭' : 'Close'}
                    </button>
                </div>
            </div>
        </div>,
        document.body
    );
}
