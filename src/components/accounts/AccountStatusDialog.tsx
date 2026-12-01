import { useEffect, useRef, useState } from 'react';
import { createPortal } from 'react-dom';
import { Link } from 'react-router-dom';
import { RefreshCw, Search, X } from 'lucide-react';
import { useTranslation } from 'react-i18next';
import type { AccountReadiness, Availability } from '../../utils/dashboardOverview';
import { quotaDisplay } from '../../utils/menuBarOverview';
import AccountAvailability, { readinessReason } from './AccountAvailability';
import { usePrivacyMode, maskEmail, formatAccountLabel } from '../../utils/privacy';
import './AccountViews.css';

export default function AccountStatusDialog({ entries, threshold, scope, onClose, onRefresh }: {
    entries: AccountReadiness[]; threshold: number; scope: string; onClose: () => void; onRefresh: () => unknown;
}) {
    const { t, i18n } = useTranslation();
    const [privacyMode] = usePrivacyMode();
    const [filter, setFilter] = useState<Availability | 'all'>('all');
    const [search, setSearch] = useState('');
    const dialog = useRef<HTMLDivElement>(null);
    const close = useRef(onClose); close.current = onClose;
    useEffect(() => {
        const previous = document.activeElement as HTMLElement | null;
        dialog.current?.focus();
        const key = (event: KeyboardEvent) => {
            if (event.key === 'Escape') { event.preventDefault(); close.current(); }
            if (event.key !== 'Tab') return;
            const items = [...(dialog.current?.querySelectorAll<HTMLElement>('button:not(:disabled), input, a[href]') || [])];
            const first = items[0], last = items[items.length - 1];
            if (!items.length) { event.preventDefault(); return; }
            if (event.shiftKey && (document.activeElement === first || document.activeElement === dialog.current)) { event.preventDefault(); last.focus(); }
            else if (!event.shiftKey && (document.activeElement === last || document.activeElement === dialog.current)) { event.preventDefault(); first.focus(); }
        };
        window.addEventListener('keydown', key);
        return () => { window.removeEventListener('keydown', key); previous?.focus(); };
    }, []);
    const counts = { all: entries.length, available: 0, unavailable: 0, unknown: 0 };
    entries.forEach(entry => counts[entry.status]++);
    const rank = { unavailable: 0, unknown: 1, available: 2 };
    const rows = entries.filter(entry => (filter === 'all' || entry.status === filter) &&
        `${entry.view.account.email} ${entry.view.account.name || ''} ${entry.view.account.custom_label || ''}`.toLowerCase().includes(search.toLowerCase()))
        .sort((a, b) => rank[a.status] - rank[b.status]);
    return createPortal(<div className="account-status-overlay" onMouseDown={event => { if (event.target === event.currentTarget) onClose(); }}>
        <div ref={dialog} tabIndex={-1} role="dialog" aria-modal="true" aria-labelledby="account-status-title" className="account-status-dialog">
            <header className="status-dialog-header"><div><h2 id="account-status-title">{t('account_availability.details_title')}</h2>
                <p>{t('account_availability.scope_hint', { scope, threshold })}</p></div>
                <button type="button" onClick={onClose} aria-label={t('common.close')} className="status-icon-button"><X size={19} /></button>
            </header>
            <div className="status-dialog-controls"><div className="status-filter-tabs" aria-label={t('account_availability.filter')}>
                {(['all', 'unavailable', 'unknown', 'available'] as const).map(status => <button key={status} type="button" aria-pressed={filter === status} onClick={() => setFilter(status)}>
                    {t(`account_availability.${status}`)} <span>{counts[status]}</span></button>)}
            </div><label className="status-search"><Search size={14} /><input type="search" aria-label={t('account_availability.search')} placeholder={t('account_availability.search')} value={search} onChange={event => setSearch(event.target.value)} /></label></div>
            <div className="status-dialog-list">
                {!rows.length && <p className="status-empty">{t('account_availability.no_matches')}</p>}
                {rows.map(entry => {
                    const account = entry.view.account;
                    const label = formatAccountLabel(account, privacyMode);
                    const displayEmail = maskEmail(account.email, privacyMode);
                    const updated = account.quota?.last_updated;
                    return <article key={account.id} data-status-account={account.id} className="status-account-row">
                        <div className="status-row-heading"><div className="min-w-0"><h3>{label}</h3>{label !== account.email && <p className="status-email">{displayEmail}</p>}</div>
                            <AccountAvailability detail={entry} threshold={threshold} /></div>
                        <p className="status-row-reason">{readinessReason(entry, t, threshold)}</p>
                        <div className="status-row-pools">{(['gemini', 'other'] as const).map(family => <span key={family}>
                            {family === 'gemini' ? 'Gemini' : 'Claude / GPT'} <b>{t('account_availability.window_5h')} {quotaDisplay(entry.view.windows['5h'][family].remaining)}</b>
                            <b>{t('account_availability.window_weekly')} {quotaDisplay(entry.view.windows.weekly[family].remaining)}</b>
                        </span>)}</div>
                        <p className="status-row-updated">{t('account_availability.last_updated', { time: updated && updated > 0 ? new Date(updated * 1000).toLocaleString(i18n.language) : t('account_availability.never_updated') })}</p>
                    </article>;
                })}
            </div>
            <footer className="status-dialog-footer"><span>{t('account_availability.cached_hint')}</span><div>
                <button type="button" onClick={() => { void onRefresh(); }}><RefreshCw size={13} />{t('account_availability.reread')}</button>
                <Link to="/accounts" onClick={onClose}>{t('account_availability.manage')}</Link>
            </div></footer>
        </div>
    </div>, document.body);
}
