import { useCallback, useEffect, useRef, useState } from 'react';
import { listen } from '@tauri-apps/api/event';
import { CalendarClock, Check, Play, RefreshCw, Save, Square } from 'lucide-react';
import { useTranslation } from 'react-i18next';
import { request as invoke } from '../../utils/request';
import { usePrivacyMode, maskEmail } from '../../utils/privacy';
import { getAccountTier } from '../../utils/accountTier';
import { useAccountStore } from '../../stores/useAccountStore';

type Group = 'claude' | 'gemini' | 'argon' | 'carbon';
type Config = { enabled: boolean; account_ids: string[]; groups: Group[]; models: Partial<Record<Group, string>> };
type RecordEntry = { id: string; account_id: string; group: Group; model: string; cycle_end: number; started_at: number; finished_at: number | null; status: string; detail: string; reset_confirmed: boolean; http_status?: number; rejection_reason?: string; retry_after?: number };
type AccountItem = { id: string; label: string; email: string; unavailable: boolean; resets: Partial<Record<Group, number | null>>; fractions?: Partial<Record<Group, number | null>> };
type Snapshot = { config: Config; busy: boolean; accounts: AccountItem[]; models: { id: string; label: string; group: Group }[]; history: RecordEntry[]; cooldown_until?: number | null };
type RunSummary = { attempted: number; accepted: number; confirmed: number; rejected: number; unknown: number; skipped_used: number; skipped_claimed: number; skipped_unavailable: number; quota_refresh_failed: number };
const GROUPS: Group[] = ['claude', 'gemini', 'argon', 'carbon'];
const initial: Config = { enabled: false, account_ids: [], groups: [...GROUPS], models: {} };
const normalizeErrorCode = (value: unknown) => String(value ?? '').replace(/^Error:\s*/i, '').trim();

export default function WeeklyWarmupSettings({ active }: { active: boolean }) {
    const { t } = useTranslation();
    const [privacyMode] = usePrivacyMode();
    const storeAccounts = useAccountStore(state => state.accounts);
    const tierOf = (id: string) => { const found = storeAccounts.find(a => a.id === id); return found ? getAccountTier(found) : 'unknown'; };
    const [snapshot, setSnapshot] = useState<Snapshot | null>(null);
    const [draft, setDraft] = useState<Config>(initial);
    const dirty = useRef(false);
    const [changed, setChanged] = useState(false);
    const [saving, setSaving] = useState(false);
    const [running, setRunning] = useState(false);
    const [error, setError] = useState('');
    const [notice, setNotice] = useState('');
    const refresh = useCallback(async () => {
        const next = await invoke<Snapshot>('get_weekly_warmup_snapshot');
        setSnapshot(next);
        if (!dirty.current) setDraft(next.config);
        return next;
    }, []);
    useEffect(() => {
        if (!active) return;
        void refresh().catch(e => setError(normalizeErrorCode(e)));
        const timer = window.setInterval(() => void refresh().catch(() => {}), 5000);
        let unlisten: (() => void) | null = null;
        let disposed = false;
        void Promise.resolve(listen('warmup://updated', () => { void refresh().catch(() => {}); }))
            .then(stopListen => {
                if (disposed) stopListen();
                else unlisten = stopListen;
            })
            .catch(() => null);
        return () => {
            disposed = true;
            window.clearInterval(timer);
            if (unlisten) unlisten();
        };
    }, [active, refresh]);
    const pruneMissingAccounts = useCallback((config: Config, accounts: AccountItem[] | undefined): Config => {
        if (!accounts) return config;
        const known = new Set(accounts.map(account => account.id));
        const filtered = config.account_ids.filter(id => known.has(id));
        return filtered.length === config.account_ids.length ? config : { ...config, account_ids: filtered };
    }, []);
    const edit = (next: Config) => { dirty.current = true; setChanged(true); setDraft(next); setNotice(''); setError(''); };
    const save = async (next = draft) => {
        const cleaned = pruneMissingAccounts(next, snapshot?.accounts);
        if (cleaned.enabled && (!cleaned.account_ids.length || !cleaned.groups.length)) { setError('warmup_select_accounts_groups'); return; }
        setSaving(true); setError('');
        try {
            const saved = await invoke<Config>('set_weekly_warmup_config', { config: cleaned });
            dirty.current = false; setChanged(false); setDraft(saved);
            await refresh(); setNotice(t('weekly_warmup.saved'));
        } catch (e) { setError(normalizeErrorCode(e)); }
        finally { setSaving(false); }
    };
    const stop = () => void save({ ...draft, enabled: false });
    const run = async () => {
        const cleaned = pruneMissingAccounts(draft, snapshot?.accounts);
        if (changed && (!cleaned.account_ids.length || !cleaned.groups.length)) { setError('warmup_select_accounts_groups'); return; }
        setRunning(true); setError(''); setNotice('');
        const previous = new Set(snapshot?.history.map(item => item.id));
        try {
            if (changed || !snapshot?.config.enabled) {
                const saved = await invoke<Config>('set_weekly_warmup_config', { config: { ...cleaned, enabled: true } });
                dirty.current = false; setChanged(false); setDraft(saved);
            }
            const summary = await invoke<RunSummary | undefined>('run_weekly_warmup_now');
            const next = await refresh();
            if (summary && typeof summary.attempted === 'number') {
                if (summary.attempted > 0) {
                    setNotice(t('weekly_warmup.finished_summary', {
                        attempted: summary.attempted,
                        accepted: summary.accepted,
                        confirmed: summary.confirmed,
                    }));
                } else if (summary.quota_refresh_failed > 0) {
                    setError('warmup_quota_refresh_failed');
                } else {
                    setNotice(t('weekly_warmup.no_tasks'));
                }
            } else {
                setNotice(t(next.history.some(item => !previous.has(item.id)) ? 'weekly_warmup.finished' : 'weekly_warmup.no_tasks'));
            }
        } catch (e) { setError(normalizeErrorCode(e)); }
        finally { setRunning(false); }
    };
    const busy = running || Boolean(snapshot?.busy);
    const cooling = Boolean(snapshot?.cooldown_until && snapshot.cooldown_until * 1000 > Date.now());
    const canRunNow = changed ? (draft.account_ids.length > 0 && draft.groups.length > 0) : Boolean(snapshot?.config.enabled);
    const eligibleIds = (snapshot?.accounts || []).filter(account => !account.unavailable).map(account => account.id);
    const selectAllEligible = () => {
        const retainedUnavailable = draft.account_ids.filter(id => snapshot?.accounts.some(a => a.id === id && a.unavailable));
        edit({ ...draft, account_ids: Array.from(new Set([...eligibleIds, ...retainedUnavailable])) });
    };
    const clearAccounts = () => edit({ ...draft, account_ids: [] });
    const formatAccountName = (account: { label: string; email: string }) =>
        account.label === account.email ? maskEmail(account.email, privacyMode) : account.label;
    const date = (value: number | null | undefined) => value ? new Date(value * 1000).toLocaleString() : t('weekly_warmup.unknown');
    return <div className="space-y-5" data-testid="weekly-warmup-settings">
        <section className="rounded-2xl border border-blue-200/80 bg-white p-5 shadow-sm dark:border-blue-900/50 dark:bg-slate-900/80">
            <div className="flex items-start justify-between gap-5">
                <div className="flex gap-3">
                    <span className="flex h-10 w-10 shrink-0 items-center justify-center rounded-xl bg-blue-50 text-blue-600 dark:bg-blue-500/10"><CalendarClock className="h-5 w-5" /></span>
                    <div><h3 className="font-semibold text-gray-900 dark:text-gray-100">{t('weekly_warmup.title')}</h3>
                        <p className="mt-1 text-xs leading-relaxed text-gray-500">{t('weekly_warmup.description')}</p>
                    </div>
                </div>
                <button type="button" role="switch" aria-label={t('weekly_warmup.enable')} aria-checked={snapshot?.config.enabled || false}
                    disabled={!snapshot || saving} onClick={() => void save({ ...draft, enabled: !snapshot?.config.enabled })}
                    className="shrink-0 rounded-full focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-blue-500 disabled:opacity-50">
                    <span className={`relative inline-flex h-6 w-11 items-center rounded-full transition-colors ${snapshot?.config.enabled ? 'bg-blue-600' : 'bg-gray-300 dark:bg-slate-600'}`}>
                        <span className={`inline-block h-5 w-5 rounded-full bg-white shadow transition-transform ${snapshot?.config.enabled ? 'translate-x-[22px]' : 'translate-x-0.5'}`} />
                    </span>
                </button>
            </div>
            <p className="mt-4 rounded-xl bg-amber-50 px-3 py-2 text-xs leading-relaxed text-amber-800 dark:bg-amber-500/10 dark:text-amber-200">{t('weekly_warmup.cost_notice')}</p>
            <div className="mt-5 space-y-3">
                {GROUPS.map(group => <div key={group} className="flex flex-wrap items-center gap-3 rounded-xl border border-gray-200 p-3 dark:border-slate-700">
                    <label className="flex min-w-0 items-center gap-2 text-sm font-medium text-gray-800 dark:text-gray-100 sm:min-w-[165px]">
                        <input type="checkbox" className="checkbox checkbox-sm checkbox-primary shrink-0" checked={draft.groups.includes(group)}
                            onChange={e => edit({ ...draft, groups: e.target.checked ? [...draft.groups, group] : draft.groups.filter(v => v !== group) })} />
                        <span>{t(`weekly_warmup.group_${group}`)}</span>
                    </label>
                    <select aria-label={t('weekly_warmup.model_for', { group: t(`weekly_warmup.group_${group}`) })} value={draft.models[group] || ''}
                        disabled={!draft.groups.includes(group)} onChange={e => edit({ ...draft, models: { ...draft.models, [group]: e.target.value } })}
                        className="select select-sm select-bordered w-full min-w-0 flex-1 rounded-lg bg-white text-xs dark:bg-slate-800 sm:w-auto sm:min-w-[200px]">
                        <option value="">{t('weekly_warmup.automatic_model')}</option>
                        {snapshot?.models.filter(model => model.group === group).map(model => <option key={model.id} value={model.id}>{model.label}</option>)}
                    </select>
                </div>)}
            </div>
            <div className="mt-5 flex flex-wrap items-center justify-between gap-2"><h4 className="text-sm font-semibold text-gray-900 dark:text-gray-100">{t('weekly_warmup.accounts')}</h4>
                <div className="flex flex-wrap items-center gap-2">
                    <span className="text-xs text-gray-500">{t('weekly_warmup.selected_count', { count: draft.account_ids.length })}</span>
                    <button type="button" disabled={!snapshot || eligibleIds.length === 0} onClick={selectAllEligible} className="btn btn-xs btn-ghost text-blue-600 dark:text-blue-400">{t('weekly_warmup.select_all')}</button>
                    <button type="button" disabled={!snapshot || draft.account_ids.length === 0} onClick={clearAccounts} className="btn btn-xs btn-ghost text-gray-500">{t('weekly_warmup.clear_selection')}</button>
                </div>
            </div>
            <div className="mt-2 max-h-64 space-y-2 overflow-y-auto">
                {!snapshot?.accounts.length && <p className="rounded-xl bg-gray-50 p-4 text-xs text-gray-500 dark:bg-slate-800">{t('weekly_warmup.no_accounts')}</p>}
                {snapshot?.accounts.map(account => <label key={account.id} className={`flex items-start gap-3 rounded-xl border p-3 ${account.unavailable ? 'border-gray-100 opacity-50 dark:border-slate-800' : 'border-gray-200 dark:border-slate-700'}`}>
                    <input type="checkbox" className="checkbox checkbox-sm checkbox-primary mt-0.5 shrink-0" checked={draft.account_ids.includes(account.id)} disabled={account.unavailable && !draft.account_ids.includes(account.id)}
                        onChange={e => edit({ ...draft, account_ids: e.target.checked ? [...draft.account_ids, account.id] : draft.account_ids.filter(id => id !== account.id) })} />
                    <div className="min-w-0 flex-1"><p className="flex flex-wrap items-center gap-2 break-all text-xs font-medium text-gray-800 dark:text-gray-100"><span className="min-w-0 break-all">{formatAccountName(account)}</span>{(() => { const tier = tierOf(account.id); return (tier === 'ultra' || tier === 'pro') && <span data-tier-badge={tier} className={`shrink-0 rounded px-1.5 py-0.5 text-[10px] font-bold leading-none tracking-wide ${tier === 'ultra' ? 'bg-purple-100 text-purple-700 dark:bg-purple-900/40 dark:text-purple-300' : 'bg-blue-100 text-blue-700 dark:bg-blue-900/40 dark:text-blue-300'}`}>{t(tier === 'ultra' ? 'accounts.argon_pool.tier_ultra' : 'accounts.argon_pool.tier_pro')}</span>; })()}</p>
                        {account.label !== account.email && <p className="mt-0.5 break-all text-xs text-gray-500">{maskEmail(account.email, privacyMode)}</p>}
                        <div className="mt-1 flex flex-wrap gap-x-4 gap-y-1 text-[10px] text-gray-500">
                            {account.unavailable ? t('weekly_warmup.unavailable') : GROUPS.filter(group => draft.groups.includes(group)).map(group => {
                                const frac = account.fractions?.[group];
                                const pct = typeof frac === 'number' && Number.isFinite(frac) ? Math.round(frac * 100) : null;
                                const full = pct === 100;
                                return <span key={group} className={full ? 'font-medium text-blue-600 dark:text-blue-400' : undefined}>
                                    {t(`weekly_warmup.group_${group}`)} · {pct !== null ? `${pct}% · ` : ''}{date(account.resets[group])}
                                </span>;
                            })}
                        </div>
                    </div>
                </label>)}
            </div>
            <div className="mt-5 flex flex-wrap gap-2 border-t border-gray-100 pt-4 dark:border-slate-800">
                <button type="button" disabled={!snapshot || saving || !changed} onClick={() => void save()} className="btn btn-sm border-0 bg-blue-600 text-white hover:bg-blue-700 disabled:opacity-40"><Save className="h-3.5 w-3.5" />{t('weekly_warmup.save')}</button>
                <button type="button" disabled={!snapshot || !canRunNow || busy || cooling || saving} onClick={() => void run()} className="btn btn-sm btn-outline"><Play className="h-3.5 w-3.5" />{t(busy ? 'weekly_warmup.running' : 'weekly_warmup.run_now')}</button>
                {snapshot?.config.enabled && <button type="button" disabled={saving} onClick={stop} className="btn btn-sm btn-outline text-red-600"><Square className="h-3.5 w-3.5" />{t('weekly_warmup.stop')}</button>}
                <button type="button" disabled={!snapshot} onClick={() => void refresh().catch(e => setError(normalizeErrorCode(e)))} className="btn btn-sm btn-ghost"><RefreshCw className="h-3.5 w-3.5" />{t('weekly_warmup.refresh')}</button>
            </div>
            <p className="mt-3 text-xs text-gray-500">{t(snapshot?.config.enabled ? 'weekly_warmup.enabled_hint' : 'weekly_warmup.disabled_hint')}</p>
            <p className="mt-2 text-xs leading-relaxed text-gray-500">{t('weekly_warmup.manual_retry_hint')}</p>
            {cooling && <p role="status" className="mt-2 text-xs text-amber-600">{t('weekly_warmup.cooldown_until', { time: date(snapshot?.cooldown_until) })}</p>}
            {changed && <p className="mt-2 text-xs text-amber-600">{t('weekly_warmup.unsaved')}</p>}
            {notice && <p role="status" className="mt-3 flex gap-1.5 text-xs text-emerald-700 dark:text-emerald-300"><Check className="h-3.5 w-3.5 shrink-0" />{notice}</p>}
            {error && <p role="alert" className="mt-3 break-words text-xs text-red-600">{t(`weekly_warmup.errors.${error}`, { defaultValue: t('weekly_warmup.failed') })}</p>}
        </section>
        <section className="overflow-hidden rounded-2xl border border-gray-200 bg-white dark:border-slate-800 dark:bg-slate-900/80">
            <div className="border-b border-gray-100 px-5 py-4 dark:border-slate-800"><h3 className="text-sm font-semibold text-gray-900 dark:text-gray-100">{t('weekly_warmup.history')}</h3>
                <p className="mt-1 text-xs text-gray-500">{t('weekly_warmup.history_hint')}</p></div>
            {!snapshot?.history.length ? <p className="p-6 text-center text-xs text-gray-400">{t('weekly_warmup.no_history')}</p> : <div className="overflow-x-auto"><table className="w-full text-left text-xs"><thead className="bg-gray-50 text-gray-500 dark:bg-slate-800"><tr>
                {['time', 'account', 'model', 'result'].map(key => <th key={key} className="px-4 py-3 font-medium">{t(`weekly_warmup.${key}`)}</th>)}
            </tr></thead><tbody>{snapshot.history.map(entry => {
                const account = snapshot.accounts.find(a => a.id === entry.account_id);
                const http = entry.http_status || Number(/^http_(\d{3})$/.exec(entry.detail)?.[1]) || null;
                const retryable = (http !== null && [400, 401, 403, 404, 405, 406, 413, 415, 422, 429].includes(http))
                    || entry.rejection_reason === 'connection_failed';
                const status = (entry.status === 'pending' && !snapshot.busy) || (entry.status === 'rejected' && !retryable) ? 'unknown' : entry.status;
                const explanation = entry.rejection_reason ? t(`weekly_warmup.reasons.${entry.rejection_reason}`, { defaultValue: t('weekly_warmup.reasons.rejected') })
                    : http === 429 ? t('weekly_warmup.reasons.limited_unknown')
                        : entry.detail === 'warmup_cancelled_unknown' ? t('weekly_warmup.reasons.cancelled') : null;
                const superseded = snapshot.history.some(other => other.account_id === entry.account_id && other.group === entry.group && other.started_at > entry.started_at && other.status !== 'rejected');
                return <tr key={entry.id} className="border-t border-gray-100 dark:border-slate-800"><td className="whitespace-nowrap px-4 py-3 text-gray-500">{date(entry.started_at)}</td>
                    <td className="max-w-[180px] break-all px-4 py-3 text-gray-700 dark:text-gray-200">{account ? formatAccountName(account) : t('weekly_warmup.removed_account')}</td>
                    <td className="px-4 py-3"><p className="text-gray-700 dark:text-gray-200">{entry.model}</p><p className="mt-1 text-[10px] text-gray-400">{t(`weekly_warmup.group_${entry.group}`)}</p></td>
                    <td className="min-w-[190px] max-w-[340px] px-4 py-3"><span className={status === 'accepted' ? 'text-emerald-600' : status === 'rejected' && http !== 429 ? 'text-red-600' : 'text-amber-600'}>{t(http === 429 && status === 'rejected' ? 'weekly_warmup.status_limited' : `weekly_warmup.status_${status}`)}</span>
                        <p className="mt-1 text-[11px] leading-relaxed text-gray-500">{entry.reset_confirmed ? t('weekly_warmup.confirmed') : status === 'accepted' ? t('weekly_warmup.not_confirmed') : http ? `HTTP ${http}${explanation ? ` · ${explanation}` : ''}` : explanation || t('weekly_warmup.not_retried')}</p>
                        {entry.retry_after && status === 'rejected' && entry.retry_after * 1000 > Date.now() && <p className="mt-1 text-[11px] text-gray-500">{t('weekly_warmup.cooldown_until', { time: date(entry.retry_after) })}</p>}
                        {status === 'rejected' && retryable && !superseded && !cooling && (!entry.retry_after || entry.retry_after * 1000 <= Date.now()) && <p className="mt-1 text-[11px] text-gray-500">{t('weekly_warmup.manual_retry_available')}</p>}</td>
                </tr>;
            })}</tbody></table></div>}
        </section>
    </div>;
}
