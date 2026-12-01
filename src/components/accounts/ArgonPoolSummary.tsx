import { useEffect, useId, useMemo, useRef, useState, type CSSProperties } from 'react';
import { createPortal } from 'react-dom';
import { ChevronRight, Clock, Flame, Orbit, TrendingUp, X, Zap } from 'lucide-react';
import { useTranslation } from 'react-i18next';
import type { DashboardSnapshot } from '../../utils/accountDashboard';
import {
    argonPoolOverview,
    ARGON_MISSING_ACCOUNT_TOKENS,
    type ArgonPoolAccount,
} from '../../utils/argonPoolOverview';
import { formatTimeRemaining } from '../../utils/format';
import { formatCompactTokens, type BucketValuation } from '../../utils/quotaValuation';
import { formatAccountLabel, maskDisplayName, usePrivacyMode } from '../../utils/privacy';
import './ArgonPoolSummary.css';

const ACCOUNT_COLORS = ['#3b82f6', '#8b5cf6', '#10b981', '#f59e0b', '#0ea5e9', '#ec4899', '#14b8a6', '#6366f1'];

const percentage = (value: number | null, language: string) => value === null ? '—' :
    `${new Intl.NumberFormat(language, { maximumFractionDigits: 1 }).format(value)}%`;

export default function ArgonPoolSummary({ snapshot, now = Date.now(), staleMinutes = 15, valuationsMap }: {
    snapshot: DashboardSnapshot | null | undefined; now?: number; staleMinutes?: number;
    valuationsMap?: Record<string, BucketValuation[]>;
}) {
    const { t, i18n } = useTranslation();
    const [privacyMode] = usePrivacyMode();
    const maskedSnapshot = useMemo(() => {
        if (!snapshot || !privacyMode) return snapshot;
        return {
            ...snapshot,
            accounts: snapshot.accounts.map(acc => ({
                ...acc,
                email: formatAccountLabel(acc, true),
                name: acc.custom_label ? acc.name : (acc.name ? maskDisplayName(acc.name, true) : acc.name),
            })),
        };
    }, [snapshot, privacyMode]);
    const summary = useMemo(() => argonPoolOverview(maskedSnapshot, now, staleMinutes, valuationsMap), [maskedSnapshot, now, staleMinutes, valuationsMap]);
    const tokenSummary = t('accounts.argon_pool.token_pool_summary', {
        remaining: formatCompactTokens(summary.totalRemainingTokens), total: formatCompactTokens(summary.totalCapacityTokens),
    });
    const tierBadge = (row: ArgonPoolAccount) => row.tier === 'ultra' || row.tier === 'pro'
        ? <span className={`argon-pool-tier is-${row.tier}`}>{t(`accounts.argon_pool.tier_${row.tier}`)}</span> : null;
    const allModelsHint = t('accounts.argon_pool.models_all_gemini4');
    const sourceLabel = (row: ArgonPoolAccount) => t(`accounts.argon_pool.source_${row.tokenSource === 'tier_baseline' ? 'baseline' : row.tokenSource}`);

    const slotColors = useMemo(
        () => summary.accounts.map((_, index) => ACCOUNT_COLORS[index % ACCOUNT_COLORS.length]),
        [summary.accounts],
    );

    const [open, setOpen] = useState(false);
    const dialog = useRef<HTMLDivElement>(null);
    const titleId = useId();
    const display = percentage(summary.remaining, i18n.language);
    const rowDescription = (row: ArgonPoolAccount) => row.remaining === null
        ? t(`account_availability.reason_${row.reason || 'unknown'}`)
        : `${t('accounts.argon_pool.account_remaining', { name: row.label, percent: percentage(row.remaining, i18n.language) })} · ${allModelsHint}`;

    useEffect(() => {
        if (!open) return;
        const previous = document.activeElement as HTMLElement | null;
        dialog.current?.focus();
        const onKey = (event: KeyboardEvent) => {
            if (event.key === 'Escape') { event.preventDefault(); setOpen(false); }
            if (event.key !== 'Tab') return;
            const items = [...(dialog.current?.querySelectorAll<HTMLElement>('button:not(:disabled)') || [])];
            if (!items.length) { event.preventDefault(); return; }
            const first = items[0], last = items[items.length - 1];
            if (event.shiftKey && (document.activeElement === first || document.activeElement === dialog.current)) { event.preventDefault(); last.focus(); }
            else if (!event.shiftKey && (document.activeElement === last || document.activeElement === dialog.current)) { event.preventDefault(); first.focus(); }
        };
        window.addEventListener('keydown', onKey);
        return () => { window.removeEventListener('keydown', onKey); previous?.focus(); };
    }, [open]);

    const coverage = t('accounts.argon_pool.coverage', { known: summary.covered, total: summary.total });
    const nextMilestone = summary.forecast.nextMilestone;
    const nextDuration = nextMilestone ? formatTimeRemaining(nextMilestone.resetTime, now) : null;

    return <>
        <section className="argon-pool-summary" data-testid="argon-pool-summary" data-argon-pool data-complete={summary.complete} aria-label={t('accounts.argon_pool.title')}>
            <header className="argon-pool-heading">
                <h2><Orbit size={15} aria-hidden="true" />{t('accounts.argon_pool.title')}</h2>
                <span className="argon-pool-coverage">{coverage}</span>
                <span className="argon-pool-token-badge" title={t('accounts.argon_pool.token_weighted')}>{t('accounts.argon_pool.token_weighted')}</span>
                {nextMilestone && nextDuration && (
                    <button
                        type="button"
                        className="argon-pool-recovery-pill"
                        onClick={() => setOpen(true)}
                        title={t('accounts.argon_pool.next_recovery_tooltip', {
                            account: nextMilestone.accountLabel,
                            time: nextDuration,
                            gain: nextMilestone.poolGain,
                            target: nextMilestone.poolAfter
                        })}
                        aria-label={t('accounts.argon_pool.next_recovery', {
                            time: nextDuration,
                            gain: nextMilestone.poolGain,
                            target: nextMilestone.poolAfter
                        })}
                    >
                        <Zap size={11} className="argon-recovery-icon" aria-hidden="true" />
                        <span className="argon-recovery-time">{nextDuration}</span>
                        <span className="argon-recovery-gain">+{nextMilestone.poolGain}% (≈ +{formatCompactTokens(nextMilestone.gainTokens)})</span>
                        <span className="argon-recovery-arrow">➔</span>
                        <b className="argon-recovery-target">{nextMilestone.poolAfter}%</b>
                    </button>
                )}
                <span className="argon-pool-total"><span>{t('accounts.argon_pool.remaining')}</span><strong data-argon-total>{display}</strong><span className="argon-pool-token-total" data-argon-tokens>{tokenSummary}</span></span>
            </header>
            <button type="button" className="argon-pool-bar-button" disabled={!summary.total} onClick={() => setOpen(true)}
                aria-haspopup="dialog" aria-label={t('accounts.argon_pool.open_details')}>
                <span className="argon-pool-track" role={summary.complete ? 'meter' : 'img'}
                    aria-label={summary.complete ? t('accounts.argon_pool.total_remaining', { percent: display }) : t('accounts.argon_pool.partial', { known: summary.covered, total: summary.total })}
                    aria-valuemin={summary.complete ? 0 : undefined} aria-valuemax={summary.complete ? 100 : undefined} aria-valuenow={summary.remaining ?? undefined}>
                    {summary.accounts.map((row, index) => <span key={row.id} className={`argon-pool-segment ${row.remaining === null ? 'is-unknown' : ''}`}
                        style={{ width: `${row.weight * (row.remaining ?? 100)}%`, '--argon-account-color': slotColors[index] } as CSSProperties}
                        title={rowDescription(row)} data-argon-segment={row.id}>
                        {row.remaining !== null && <i style={{ width: '100%' }} />}
                    </span>)}
                    {summary.missing > 0 && <span className="argon-pool-segment is-unknown" style={{ width: `${summary.totalCapacityTokens > 0 ? summary.missing * ARGON_MISSING_ACCOUNT_TOKENS / summary.totalCapacityTokens * 100 : 0}%` }}
                        title={t('accounts.argon_pool.missing_accounts', { count: summary.missing })} />}
                    {!summary.total && <span className="argon-pool-segment is-unknown" style={{ width: '100%' }} />}
                    <span className="argon-pool-used" aria-hidden="true" />
                </span>
            </button>
            <footer className="argon-pool-caption">
                <div className="argon-pool-legend" aria-hidden="true">{summary.accounts.slice(0, 8).map((row, index) =>
                    <span className={`argon-pool-legend-item ${row.remaining === null ? 'is-unknown' : ''}`} key={row.id} title={row.label}>
                        <i style={{ background: slotColors[index] }} /><span>{row.label}</span><b>{percentage(row.remaining, i18n.language)}</b>
                        <b className="argon-pool-weight">{formatCompactTokens(row.remainingTokens)}</b>
                    </span>)}</div>
                {(!snapshot || !summary.total || !summary.complete) && (
                    <span className="argon-pool-note">{!snapshot ? t('common.loading') : !summary.total ? t('accounts.argon_pool.empty')
                        : summary.knownMean === null ? t('accounts.argon_pool.no_valid_data')
                            : t('accounts.argon_pool.known_average', { percent: percentage(summary.knownMean, i18n.language) })}</span>
                )}
                <button type="button" className="argon-pool-details-button" disabled={!summary.total} onClick={() => setOpen(true)} aria-haspopup="dialog">
                    {t('accounts.argon_pool.details', { count: summary.total })}<ChevronRight size={12} aria-hidden="true" />
                </button>
            </footer>
        </section>
        {open && createPortal(<div className="argon-pool-overlay" onMouseDown={event => { if (event.target === event.currentTarget) setOpen(false); }}>
            <div className="argon-pool-dialog" role="dialog" aria-modal="true" aria-labelledby={titleId} tabIndex={-1} ref={dialog}>
                <header><div><h2 id={titleId}>{t('accounts.argon_pool.title')}</h2><p>{t('accounts.argon_pool.method_hint')}</p></div>
                    <button type="button" onClick={() => setOpen(false)} aria-label={t('common.close')}><X size={18} /></button>
                </header>
                <div className="argon-pool-dialog-total"><span>{coverage}</span><strong>{t('accounts.argon_pool.remaining')} {display} · {tokenSummary}</strong></div>

                <div className="argon-pool-dialog-scrollable">
                    {/* 智能烧号建议 */}
                    {summary.forecast.recommendedAccount && (
                        <div className="argon-pool-recommend-card">
                            <div className="argon-pool-recommend-badge">
                                <Flame size={13} aria-hidden="true" />
                                <span>{t('accounts.argon_pool.recommend_title')}</span>
                            </div>
                            <div className="argon-pool-recommend-content">
                                <strong className="argon-pool-recommend-account">
                                    {summary.forecast.recommendedAccount.accountLabel}
                                </strong>
                                <p className="argon-pool-recommend-text">
                                    {t('accounts.argon_pool.recommend_tokens_desc', {
                                        name: summary.forecast.recommendedAccount.accountLabel,
                                        weight: summary.forecast.recommendedAccount.weightPct,
                                        time: formatTimeRemaining(summary.forecast.recommendedAccount.resetTime, now),
                                        percent: `${summary.forecast.recommendedAccount.remaining}%`,
                                        tokens: formatCompactTokens(summary.forecast.recommendedAccount.remainingTokens),
                                    })}
                                </p>
                            </div>
                        </div>
                    )}

                    {/* 额度恢复预测时间线 */}
                    {summary.forecast.timeline.length > 0 && (
                        <section className="argon-pool-forecast-section">
                            <div className="argon-pool-forecast-header">
                                <div className="argon-pool-forecast-title">
                                    <TrendingUp size={14} aria-hidden="true" />
                                    <h3>{t('accounts.argon_pool.forecast_title')}</h3>
                                </div>
                                {summary.forecast.fullyRecoveredAt && (
                                    <span className="argon-pool-forecast-full">
                                        {t('accounts.argon_pool.full_recovery_in', {
                                            time: formatTimeRemaining(new Date(summary.forecast.fullyRecoveredAt).toISOString(), now)
                                        })}
                                    </span>
                                )}
                            </div>
                            <div className="argon-pool-timeline">
                                {summary.forecast.timeline.map((step, idx) => (
                                    <div key={step.slotId + idx} className="argon-timeline-item">
                                        <div className="argon-timeline-left">
                                            <span className="argon-timeline-node" />
                                            {idx < summary.forecast.timeline.length - 1 && <span className="argon-timeline-connector" />}
                                        </div>
                                        <div className="argon-timeline-info">
                                            <div className="argon-timeline-row">
                                                <span className="argon-timeline-countdown">
                                                    <Clock size={11} aria-hidden="true" />
                                                    {formatTimeRemaining(step.resetTime, now)} 后
                                                </span>
                                                <span className="argon-timeline-account-label">
                                                    {t('accounts.argon_pool.step_account_full', { account: step.accountLabel })}
                                                </span>
                                                <div className="argon-timeline-shift">
                                                    <span className="argon-shift-before">{step.poolBefore}%</span>
                                                    <span className="argon-shift-gain">+{step.poolGain}%</span>
                                                    <span className="argon-shift-tokens">(≈ +{formatCompactTokens(step.gainTokens)})</span>
                                                    <span className="argon-shift-arrow">➔</span>
                                                    <strong className="argon-shift-after">{step.poolAfter}%</strong>
                                                </div>
                                            </div>
                                            <div className="argon-timeline-bar-track">
                                                <div className="argon-timeline-bar-base" style={{ width: `${step.poolBefore}%` }} />
                                                <div className="argon-timeline-bar-gain" style={{ left: `${step.poolBefore}%`, width: `${step.poolGain}%` }} />
                                            </div>
                                        </div>
                                    </div>
                                ))}
                            </div>
                        </section>
                    )}

                    {/* 各槽位当前额度列表 */}
                    <div className="argon-pool-account-list">
                        {summary.accounts.map((row, index) => {
                            const isRecommended = summary.forecast.recommendedAccount?.slotId === row.id;
                            const nextReset = row.resets && row.resets.length > 0
                                ? row.resets.map(r => Date.parse(r)).filter(t => Number.isFinite(t) && t > now)[0]
                                : null;
                            const resetLabel = nextReset ? formatTimeRemaining(new Date(nextReset).toISOString(), now) : null;

                            return (
                                <article key={row.id} data-argon-detail={row.id}>
                                    <span className="argon-pool-account-color" style={{ background: slotColors[index] }} />
                                    <div className="argon-pool-account-copy">
                                        <div className="argon-pool-account-name-row">
                                            <h3>{row.label}</h3>
                                            {tierBadge(row)}
                                            <span className="argon-pool-weight" title={sourceLabel(row)}>{t('accounts.argon_pool.weight_badge', { pct: row.weightPct })}</span>
                                            {isRecommended && (
                                                <span className="argon-burn-tag">
                                                    <Flame size={10} aria-hidden="true" />
                                                    {t('accounts.argon_pool.recommend_badge')}
                                                </span>
                                            )}
                                        </div>
                                        <p>{row.remaining === null ? t(`account_availability.reason_${row.reason || 'unknown'}`) : allModelsHint}</p>
                                    </div>
                                    <div className="argon-pool-account-metrics">
                                        <strong>{percentage(row.remaining, i18n.language)}</strong>
                                        <span className="argon-pool-account-tokens" title={sourceLabel(row)}>
                                            {t('accounts.argon_pool.account_tokens_line', {
                                                remaining: formatCompactTokens(row.remainingTokens), total: formatCompactTokens(row.capacityTokens),
                                            })}
                                        </span>
                                        {resetLabel && (
                                            <span className="argon-pool-account-reset-countdown" title={t('accounts.layout.reset_in', { time: resetLabel })}>
                                                <Clock size={10} aria-hidden="true" />
                                                {resetLabel}
                                            </span>
                                        )}
                                    </div>
                                </article>
                            );
                        })}
                        {summary.missing > 0 && <p className="argon-pool-missing">{t('accounts.argon_pool.missing_accounts', { count: summary.missing })}</p>}
                    </div>
                </div>
                <footer>{t('accounts.argon_pool.unknown_hint')}</footer>
            </div>
        </div>, document.body)}
    </>;
}
