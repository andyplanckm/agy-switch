import { useMemo } from 'react';
import { Brain, CalendarDays, Clock, Lock, Orbit, Sparkles, TrendingDown, TrendingUp } from 'lucide-react';
import { useTranslation } from 'react-i18next';
import type { Account } from '../../types/account';
import { DEFAULT_PINNED_MODELS, getDisplayQuotaModels } from '../../config/modelConfig';
import { modelQuotaForWindow, modelQuotaPoolKind, quotaPoolGroups, weeklyQuotaItems } from '../../utils/menuBarQuota';
import type { QuotaPoolKind } from '../../utils/accountDashboard';
import { formatTimeRemaining, parseFlexibleDate } from '../../utils/format';
import { useConfigStore } from '../../stores/useConfigStore';
import {
    type BucketValuation,
    findBucketFor5h,
    findBucketForWeekly,
    formatValuationStructured,
} from '../../utils/quotaValuation';

export type AccountQuotaWindow = 'all' | '5h' | 'weekly';

interface QuotaRowProps {
    name: string;
    rowTitle?: string;
    poolKind?: QuotaPoolKind | null;
    percentage: number | null;
    reset?: string;
    window: '5h' | 'weekly';
    protected?: boolean;
    shared?: boolean;
    valuation?: BucketValuation;
}

function QuotaRow({ name, rowTitle, poolKind, percentage, reset, window, protected: protectedModel, shared, valuation }: QuotaRowProps) {
    const { t, i18n } = useTranslation();
    const config = useConfigStore(state => state.config);
    const isZh = i18n.language.startsWith('zh');
    const valuationEnabled = config?.quota_valuation?.enabled !== false;
    const valStructured = useMemo(() => {
        if (!valuationEnabled || !valuation) return null;
        return formatValuationStructured(
            valuation,
            config?.quota_valuation?.currency ?? 'usd',
            config?.quota_valuation?.display_mode ?? 'remaining',
            isZh
        );
    }, [valuationEnabled, valuation, config?.quota_valuation?.currency, config?.quota_valuation?.display_mode, isZh]);

    const tone = percentage === null ? 'unknown' : percentage <= 10 ? 'low' : percentage < 50 ? 'warning' : 'healthy';
    const usedDisplayPct = percentage === null ? null : Math.max(0, Math.min(100, Math.round(100 - percentage)));
    const parsed = parseFlexibleDate(reset);
    const kind = poolKind === 'other' || name.toLowerCase().includes('claude') ? 'claude'
        : poolKind === 'argon' || name.toLowerCase().includes('argon') ? 'argon'
        : poolKind === 'carbon' || name.toLowerCase().includes('carbon') ? 'carbon'
        : 'flash';
    const Icon = kind === 'claude' ? Brain : kind === 'argon' || kind === 'carbon' ? Orbit : Sparkles;
    const resetLabel = parsed
        ? parsed.getTime() <= Date.now()
            ? t('accounts.layout.reset_due')
            : formatTimeRemaining(reset!)
        : percentage !== null && percentage >= 100
            ? t('accounts.layout.cycle_not_started')
            : t('accounts.layout.not_reported');

    return (
        <div className={`account-model-row model-${kind}`} data-model-name={rowTitle || name} title={valStructured?.title || rowTitle}>
            <div className="account-model-title">
                <span className="account-model-title-left">
                    <i className="account-model-icon"><Icon size={15} /></i>
                    {protectedModel && <Lock size={12} aria-label={t('accounts.quota_protected')} />}
                    <span className="account-model-name" title={name}>{name}</span>
                    <span title={window === 'weekly' ? t(shared ? 'accounts.layout.shared_weekly' : 'accounts.layout.dedicated_weekly') : t('accounts.layout.window_5h')} className={`quota-window-tag ${window === 'weekly' ? 'is-weekly' : ''}`}>
                        {window === 'weekly' ? t(shared ? 'accounts.layout.shared_weekly' : 'accounts.layout.dedicated_weekly') : t('accounts.layout.window_5h')}
                    </span>
                    {valStructured?.lastDeltaText && (
                        <span
                            className={`account-valuation-delta ${valStructured.lastDeltaText.startsWith('↓') ? 'is-down' : 'is-up'}`}
                            title={isZh ? `最近单次刷新变化: ${valStructured.lastDeltaText}` : `Recent delta: ${valStructured.lastDeltaText}`}
                        >
                            {valStructured.lastDeltaText}
                        </span>
                    )}
                </span>
                <span className="account-model-title-right">
                    <span className="account-model-reset" title={parsed?.toLocaleString(i18n.language)}>
                        <Clock size={11} />
                        {parsed ? t('accounts.layout.reset_in', { time: resetLabel }) : resetLabel}
                    </span>
                    <strong className={`quota-number quota-${tone}`}>{usedDisplayPct === null ? '—' : `${usedDisplayPct}%`}</strong>
                </span>
            </div>
            <div
                className={`account-quota-track quota-${tone} is-usage-meter`}
                role={percentage === null ? 'img' : 'meter'}
                aria-label={`${name}: ${usedDisplayPct === null ? t('accounts.layout.not_reported') : `${usedDisplayPct}%`}`}
                aria-valuemin={usedDisplayPct === null ? undefined : 0}
                aria-valuemax={usedDisplayPct === null ? undefined : 100}
                aria-valuenow={usedDisplayPct ?? undefined}
            >
                {(() => {
                    if (percentage === null) return null;
                    const usedTotalPct = Math.max(0, Math.min(100, 100 - percentage));
                    if (usedTotalPct <= 0.05) {
                        // 未消耗时进度为 0（纯留白灰底代表池子 100% 剩余）
                        return null;
                    }
                    const split = valStructured?.attributionSplit;
                    if (!split || !split.isSharedPool) {
                        // Pro / 个人独享账号：仅记录本机已用进度，单段清晰从左向右推进
                        return (
                            <i
                                className={`quota-used-segment is-local ${percentage <= 10 ? 'is-critical' : ''}`}
                                style={{ left: '0%', width: `${usedTotalPct}%` }}
                            />
                        );
                    }
                    const locW = Math.min(usedTotalPct, Math.max(0, split.localPct ?? 0));
                    const extW = Math.min(Math.max(0, usedTotalPct - locW), Math.max(0, split.externalPct ?? 0));
                    const uncalW = Math.max(0, usedTotalPct - locW - extW);
                    return (
                        <>
                            {locW > 0.05 && (
                                <i
                                    className="quota-used-segment is-local"
                                    style={{ left: '0%', width: `${locW}%` }}
                                />
                            )}
                            {extW > 0.05 && (
                                <i
                                    className="quota-used-segment is-external"
                                    style={{ left: `${locW}%`, width: `${extW}%` }}
                                />
                            )}
                            {uncalW > 0.15 && (
                                <i
                                    className="quota-used-segment is-uncalibrated"
                                    style={{ left: `${locW + extW}%`, width: `${uncalW}%` }}
                                />
                            )}
                        </>
                    );
                })()}
            </div>
            {valuationEnabled && (
                valStructured ? (
                    <div className="account-model-valuation" title={valStructured.title}>
                        <div className="account-valuation-main-row">
                            <span className="account-valuation-used">
                                <TrendingDown size={11} className="text-sky-500 shrink-0" />
                                <span>{valStructured.usedText}</span>
                                {valStructured.usedRawText && (
                                    <span className="account-valuation-raw">({valStructured.usedRawText})</span>
                                )}
                            </span>
                            {valStructured.quotaText && (
                                <span className="account-valuation-quota">
                                    <TrendingUp size={11} className="text-violet-500 shrink-0" />
                                    <span className="account-valuation-quota-text">{valStructured.quotaText}</span>
                                    {valStructured.badge && <span className="account-valuation-badge">{valStructured.badge}</span>}
                                </span>
                            )}
                        </div>
                        {(valStructured.attributionSplit?.summaryText || valStructured.cycleCompareText) && (
                            <div className="account-valuation-sub-row">
                                <span className="account-valuation-sub-left">
                                    {valStructured.attributionSplit?.summaryText && (
                                        <span className="account-valuation-split" title={valStructured.title}>
                                            {valStructured.attributionSplit.summaryText}
                                        </span>
                                    )}
                                </span>
                                {valStructured.cycleCompareText && (
                                    <span
                                        className={`account-valuation-compare is-${valStructured.cycleCompareTone || 'neutral'}`}
                                        title={isZh ? `上个周期总消耗环比: ${valStructured.cycleCompareText}` : `Vs previous cycle: ${valStructured.cycleCompareText}`}
                                    >
                                        {valStructured.cycleCompareText}
                                    </span>
                                )}
                            </div>
                        )}
                    </div>
                ) : (
                    <div className="account-model-valuation is-empty" aria-hidden="true">
                        <span className="account-valuation-placeholder">—</span>
                    </div>
                )
            )}
        </div>
    );
}

export default function AccountQuotaBlocks({
    account,
    pinned,
    quotaWindow,
    protectionEnabled,
    valuations,
}: {
    account: Account;
    pinned?: string[];
    quotaWindow: AccountQuotaWindow;
    protectionEnabled?: boolean;
    valuations?: BucketValuation[];
}) {
    const { t, i18n } = useTranslation();
    const config = useConfigStore(state => state.config);
    const isZh = i18n.language.startsWith('zh');
    const valuationEnabled = config?.quota_valuation?.enabled !== false;

    const models = useMemo(() => {
        const selectors = pinned?.length ? pinned : DEFAULT_PINNED_MODELS;
        const withoutClaude = selectors.filter(id => !id.toLowerCase().startsWith('claude'));
        // One named representative of the Claude pool. Missing Opus data stays unknown.
        if (selectors.some(id => id.toLowerCase().startsWith('claude'))) withoutClaude.push('claude-opus-5-5');
        return getDisplayQuotaModels(account.quota?.models, withoutClaude);
    }, [account.quota?.models, pinned]);

    // Any account reporting quota_groups (Pro or Ultra) uses the same aligned pool layout.
    const poolGroups = useMemo(
        () => quotaPoolGroups(account.quota).filter(pool => pool.kind === 'gemini' || pool.kind === 'other' || pool.kind === 'argon' || pool.kind === 'carbon'),
        [account.quota],
    );
    const weekly = weeklyQuotaItems(account.quota);
    const providers = [
        { key: 'google', name: 'GOOGLE GEMINI', models: models.filter(model => model.id.startsWith('gemini')).sort((a, b) => Number(a.id.includes('argon')) - Number(b.id.includes('argon'))) },
        { key: 'claude', name: 'ANTHROPIC CLAUDE', models: models.filter(model => model.id.startsWith('claude')) },
        { key: 'other', name: t('accounts.layout.other_models'), models: models.filter(model => !model.id.startsWith('claude') && !model.id.startsWith('gemini')) },
    ];

    if (quotaWindow === 'weekly') {
        return (
            <div className="account-quota-blocks weekly-only">
                <div className="account-provider-heading"><CalendarDays size={13} /><span>{t('accounts.layout.weekly_overview')}</span><i /></div>
                {!weekly.length && <p className="account-no-quota">{t('accounts.layout.no_weekly_data')}</p>}
                <div className="account-models">
                    {weekly.map(item => {
                        const bucketId = item.bucketId || item.id;
                        const valuation = findBucketForWeekly(valuations, bucketId);
                        return (
                            <QuotaRow
                                key={item.id}
                                name={item.title}
                                rowTitle={`${item.title} (${item.shared ? t('accounts.shared_pool') : t('accounts.dedicated_pool')})`}
                                poolKind={item.isClaude ? 'other' : item.title.toLowerCase().includes('argon') ? 'argon' : 'gemini'}
                                percentage={item.percentage}
                                reset={item.resetTime}
                                window="weekly"
                                shared={item.shared}
                                valuation={valuation}
                            />
                        );
                    })}
                </div>
            </div>
        );
    }

    if (poolGroups.length > 0) {
        const visiblePools = poolGroups
            .map(pool => {
                // Argon/Carbon are weekly-only pools: keep their weekly row in the 5h view too.
                const weeklyOnly = pool.kind === 'argon' || pool.kind === 'carbon';
                const windows = quotaWindow === 'all' || weeklyOnly
                    ? pool.windows
                    : pool.windows.filter(w => w.window === '5h');
                return { ...pool, windows, weeklyOnly };
            })
            .filter(pool => pool.windows.length > 0);

        return (
            <div className="account-quota-blocks">
                <div className="account-model-section-title"><span>{t('accounts.layout.pool_quota')}</span><span>{t('accounts.layout.used_col')}</span></div>
                {visiblePools.map(pool => {
                    const providerKey = pool.kind === 'gemini' ? 'google' : pool.kind === 'other' ? 'claude' : pool.kind;
                    const headingName = pool.kind === 'gemini'
                        ? t('accounts.layout.pool_gemini')
                        : pool.kind === 'other'
                        ? t('accounts.layout.pool_third_party')
                        : pool.shortTitle;
                    const isPoolProtected = Boolean(
                        protectionEnabled &&
                        pool.kind &&
                        account.protected_models?.some(m => modelQuotaPoolKind(m) === pool.kind)
                    );

                    return (
                        <section className="account-provider" key={pool.key} data-quota-pool={pool.key}>
                            <div className="account-provider-heading">
                                <span className={`provider-mark provider-${providerKey}`}>{providerKey === 'google' ? 'G' : providerKey === 'claude' ? '✳' : '◈'}</span>
                                <span>{headingName}</span><i />
                                <small>{t('accounts.shared_pool')}</small>
                            </div>
                            <div className="account-models">
                                {pool.windows.map(win => {
                                    const valuationPool = pool.kind === 'other' ? 'third_party' : pool.kind === 'argon' ? 'argon' : pool.kind === 'carbon' ? 'carbon' : 'gemini';
                                    const valuation = win.window === 'weekly'
                                        ? findBucketForWeekly(valuations, win.bucketId)
                                        : findBucketFor5h(valuations, valuationPool, '5h');
                                    const limitLabel = win.window === 'weekly'
                                        ? t('accounts.layout.weekly_limit')
                                        : t('accounts.layout.limit_5h');
                                    const rowName = pool.weeklyOnly ? pool.shortTitle : `${pool.shortTitle} · ${limitLabel}`;

                                    return (
                                        <QuotaRow
                                            key={win.id}
                                            name={rowName}
                                            rowTitle={rowName}
                                            poolKind={pool.kind}
                                            percentage={win.percentage}
                                            reset={win.resetTime}
                                            window={win.window}
                                            shared={pool.shared}
                                            protected={isPoolProtected}
                                            valuation={valuation}
                                        />
                                    );
                                })}
                            </div>
                        </section>
                    );
                })}
            </div>
        );
    }

    const overview = weekly.filter(item => !models.some(model => model.id.includes('argon')) || item.shared);

    return (
        <div className="account-quota-blocks">
            <div className="account-model-section-title"><span>{t('accounts.layout.model_quota')}</span><span>{t('accounts.layout.used_col')}</span></div>
            {providers.filter(provider => provider.models.length).map(provider => (
                <section className="account-provider" key={provider.key}>
                    <div className="account-provider-heading">
                        <span className={`provider-mark provider-${provider.key}`}>{provider.key === 'google' ? 'G' : provider.key === 'claude' ? '✳' : '◇'}</span>
                        <span>{provider.name}</span><i />
                        {provider.key === 'claude' && <small>{t('accounts.shared_pool')}</small>}
                    </div>
                    <div className="account-models">
                        {provider.models.map(model => {
                            const resolved = modelQuotaForWindow(model.data, account.quota, '5h');
                            const pool = model.data
                                ? modelQuotaPoolKind(model.data.name, model.data.display_name)
                                : (model.id.toLowerCase().includes('claude') || model.id.toLowerCase().includes('gpt')
                                    ? 'other'
                                    : model.id.toLowerCase().includes('argon')
                                    ? 'argon'
                                    : 'gemini');
                            const poolKind = pool === 'argon' ? 'argon' : pool === 'other' ? 'third_party' : 'gemini';
                            const valuation = findBucketFor5h(valuations, poolKind, resolved.window === 'weekly' ? 'weekly' : '5h');
                            return (
                                <QuotaRow
                                    key={model.id}
                                    name={model.label}
                                    percentage={resolved.percentage}
                                    reset={resolved.resetTime}
                                    window={resolved.window}
                                    protected={protectionEnabled && account.protected_models?.includes(model.protectedKey)}
                                    valuation={valuation}
                                />
                            );
                        })}
                    </div>
                </section>
            ))}
            {quotaWindow === 'all' && (
                <section className="quota-weekly-overview">
                    <div className="account-weekly-title"><span><CalendarDays size={12} />{t('accounts.layout.weekly_overview')}</span><span>{t('accounts.layout.used_col')}</span></div>
                    {!overview.length && <p className="account-no-quota">{t('accounts.layout.no_weekly_data')}</p>}
                    {overview.map(item => {
                        const bucketId = item.bucketId || item.id;
                        const wVal = findBucketForWeekly(valuations, bucketId);
                        const wStructured = valuationEnabled && wVal
                            ? formatValuationStructured(
                                wVal,
                                config?.quota_valuation?.currency ?? 'usd',
                                config?.quota_valuation?.display_mode ?? 'remaining',
                                isZh
                            )
                            : null;
                        const wUsedPct = item.percentage === null ? null : Math.max(0, Math.min(100, Math.round(100 - item.percentage)));
                        return (
                            <div className="account-weekly-item" key={item.id} title={wStructured?.title}>
                                <div className="account-weekly-row">
                                    <span className="account-weekly-name" title={item.title}>{item.title}{item.shared ? ` ${t('accounts.shared_pool')}` : ''}</span>
                                    <span className="account-weekly-reset" title={item.resetTime}>{parseFlexibleDate(item.resetTime) ? formatTimeRemaining(item.resetTime!) : '—'}</span>
                                    <span className={`account-weekly-value quota-${item.percentage === null ? 'unknown' : item.percentage <= 10 ? 'low' : item.percentage < 50 ? 'warning' : 'healthy'}`}>
                                        <span className="account-mini-track">{wUsedPct !== null && wUsedPct > 0 && <i style={{ width: `${wUsedPct}%` }} />}</span>
                                        <b>{wUsedPct === null ? '—' : `${wUsedPct}%`}</b>
                                    </span>
                                </div>
                                {wStructured && (
                                    <div className="account-weekly-subrow">
                                        <span className="account-weekly-used">
                                            ↓ {wStructured.usedText}
                                            {wStructured.usedRawText && (
                                                <span className="account-valuation-raw"> ({wStructured.usedRawText})</span>
                                            )}
                                        </span>
                                        {wStructured.quotaText && (
                                            <span className="account-weekly-quota">{wStructured.quotaText}</span>
                                        )}
                                    </div>
                                )}
                            </div>
                        );
                    })}
                </section>
            )}
        </div>
    );
}
