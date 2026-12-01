import { Activity, ArrowRightLeft, RefreshCw, Tag, Trash2, Download, GripVertical, Diamond, Gem, CheckCircle2, Ban, Clock, Lock } from 'lucide-react';
import { useTranslation } from 'react-i18next';
import type { Account } from '../../types/account';
import type { AccountReadiness } from '../../utils/dashboardOverview';
import type { BucketValuation } from '../../utils/quotaValuation';
import { useConfigStore } from '../../stores/useConfigStore';
import { getAccountTier } from '../../utils/accountTier';
import AccountSelection from './AccountSelection';
import AccountAvatar from './AccountAvatar';
import AccountAvailability, { readinessReason } from './AccountAvailability';
import AccountQuotaBlocks, { type AccountQuotaWindow } from './AccountQuotaBlocks';
import { getValidationBlockedStatusLabel } from './accountValidationStatus';
import { formatAccountLabel, maskEmail, usePrivacyMode } from '../../utils/privacy';
import './AccountViews.css';

interface AccountCardProps {
    account: Account; selected: boolean; onSelect: () => void; isCurrent: boolean; isRefreshing: boolean; isSwitching?: boolean;
    onSwitch: (targetIde?: string) => void; onRefresh: () => void; onEditLabel: () => void; onDelete: () => void; onExport?: () => void;
    onToggleDisabled?: () => void;
    onViewCycleHistory?: () => void;
    quotaWindow?: AccountQuotaWindow; compact?: boolean; readiness?: AccountReadiness; reserve?: number;
    valuations?: BucketValuation[];
    dragHandleProps?: { attributes?: any; listeners?: any }; isDragging?: boolean;
}
export default function AccountCard({ account, selected, onSelect, isCurrent, isRefreshing, isSwitching = false,
    onSwitch, onRefresh, onEditLabel, onDelete, onExport, onToggleDisabled, onViewCycleHistory, quotaWindow = 'all', compact = false, readiness, reserve = 10, valuations, dragHandleProps, isDragging,
}: AccountCardProps) {
    const { t, i18n } = useTranslation();
    const config = useConfigStore(state => state.config);
    const [privacyMode] = usePrivacyMode();
    const rawLabel = account.custom_label || account.name || account.email;
    const displayLabel = formatAccountLabel(account, privacyMode);
    const displayEmail = maskEmail(account.email, privacyMode);
    const tier = getAccountTier(account);
    const blocked = Boolean(account.validation_blocked && (!account.validation_blocked_until || account.validation_blocked_until * 1000 > Date.now()));
    const unavailable = Boolean(account.disabled || blocked || account.quota?.is_forbidden);
    const statusReason = blocked ? getValidationBlockedStatusLabel(account.validation_blocked_reason, t) : readinessReason(readiness, t, reserve);
    const updated = account.quota?.last_updated;
    const actionsDisabled = isRefreshing || isSwitching;
    return <article data-account-card={account.id} className={`account-card-view ${compact ? 'is-compact' : 'is-tall'} ${isCurrent ? 'is-current' : ''} ${isDragging ? 'is-dragging' : ''}`}>
        <header className="account-card-header"><div className="account-identity">
            <AccountSelection checked={selected} onChange={onSelect} disabled={isRefreshing} label={t('accounts.select_account', { email: displayEmail })} />
            <AccountAvatar id={account.id} email={account.email} label={rawLabel} tier={tier} />
            <div className="account-name">
                <div className="account-name-heading">
                    <h3 title={displayLabel}>{displayLabel}</h3>
                    {isCurrent && <span className="account-current-pill"><CheckCircle2 size={11} />{t('accounts.current_active')}</span>}
                </div>
                {rawLabel !== account.email && <p title={displayEmail}>{displayEmail}</p>}
            </div>
            {dragHandleProps && <button type="button" {...dragHandleProps.attributes} {...dragHandleProps.listeners} className="account-drag-button" title={t('accounts.drag_to_reorder')}><GripVertical size={14} /></button>}
        </div>
        <div className="account-header-meta"><span className={`account-tier tier-${tier}`}>{tier === 'ultra' ? <Gem size={11} /> : <Diamond size={11} />}{tier === 'pro' ? 'Google AI Pro' : tier === 'ultra' ? 'Google AI Ultra' : t(`accounts.${tier}`)}</span>
            <span className="account-header-statuses"><AccountAvailability detail={readiness} threshold={reserve} /></span>
        </div>
        <div className="account-readiness-reason" title={statusReason}>{readiness?.status !== 'available' ? statusReason : ''}</div>
        </header>
        <div className="account-card-quotas">{unavailable ? <div className="account-blocked-notice">
            {account.disabled ? <Ban size={23} /> : blocked ? <Clock size={23} /> : <Lock size={23} />}
            <strong>{account.disabled ? t('account_availability.reason_disabled') : blocked ? getValidationBlockedStatusLabel(account.validation_blocked_reason, t) : t('account_availability.reason_forbidden')}</strong>
            <p>{t('accounts.layout.blocked_hint')}</p>
        </div> : <AccountQuotaBlocks account={account} pinned={config?.pinned_quota_models?.models} quotaWindow={quotaWindow} protectionEnabled={config?.quota_protection.enabled} valuations={valuations} />}</div>
        <footer className="account-card-footer"><button type="button" className={`account-switch-button ${isCurrent ? 'is-active-switch' : ''}`} onClick={() => onSwitch()} disabled={isSwitching || account.disabled}
            title={account.disabled ? t('accounts.disabled_tooltip') : t('accounts.switch_account')}>
            {isCurrent ? <CheckCircle2 size={13} /> : <ArrowRightLeft size={13} className={isSwitching ? 'animate-spin' : ''} />}
            {isSwitching ? t('common.loading') : isCurrent ? t('accounts.current_active') : t('accounts.switch_account')}
        </button><div className="account-card-actions">
            {onToggleDisabled && <button type="button" onClick={onToggleDisabled} disabled={actionsDisabled} title={account.disabled ? t('accounts.enable_account') : t('accounts.disable_account')} aria-label={`${account.disabled ? t('accounts.enable_account') : t('accounts.disable_account')} ${displayEmail}`} className={account.disabled ? 'text-emerald-500 hover:text-emerald-600' : ''}>{account.disabled ? <CheckCircle2 size={14} /> : <Ban size={14} />}</button>}
            {onViewCycleHistory && <button type="button" onClick={onViewCycleHistory} title={t('accounts.cycle_history_title', '周期额度变化与消耗统计')} aria-label={t('accounts.cycle_history_title', '周期额度变化与消耗统计')}><Activity size={14} /></button>}
            <button type="button" onClick={onRefresh} disabled={isRefreshing || account.disabled} title={t('accounts.refresh_quota')} aria-label={`${t('accounts.refresh_quota')} ${displayEmail}`}><RefreshCw size={14} className={isRefreshing ? 'animate-spin' : ''} /></button>
            <button type="button" onClick={onEditLabel} disabled={actionsDisabled} title={t('accounts.edit_remark')} aria-label={`${t('accounts.edit_remark')} ${displayEmail}`}><Tag size={14} /></button>
            <button type="button" onClick={onDelete} disabled={actionsDisabled} title={t('accounts.delete_account')} aria-label={`${t('accounts.delete_account')} ${displayEmail}`} className="account-action-danger"><Trash2 size={14} /></button>
            {onExport && <button type="button" onClick={onExport} title={t('accounts.export_account')} aria-label={t('accounts.export_account')}><Download size={14} /></button>}
        </div></footer>
        <div className="account-card-updated">{t('account_availability.last_updated', { time: updated ? new Date(updated * 1000).toLocaleString(i18n.language, { month: '2-digit', day: '2-digit', hour: '2-digit', minute: '2-digit' }) : t('account_availability.never_updated') })}</div>
    </article>;
}
