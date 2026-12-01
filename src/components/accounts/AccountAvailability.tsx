import type { TFunction } from 'i18next';
import { useTranslation } from 'react-i18next';
import type { AccountReadiness } from '../../utils/dashboardOverview';

export function readinessReason(detail: AccountReadiness | undefined, t: TFunction, threshold = 10): string {
    if (detail?.reason === 'below_reserve') {
        const limits = detail.limits.map(row => `${row.family === 'gemini' ? 'Gemini' : 'Claude / GPT'} ${t(`account_availability.window_${row.window}`)} ${Math.round(row.remaining)}%`).join(' / ');
        return t('account_availability.reason_below_reserve', { limits, threshold });
    }
    return t(`account_availability.reason_${detail?.reason || 'unknown'}`, { threshold });
}
export default function AccountAvailability({ detail, threshold = 10 }: { detail?: AccountReadiness; threshold?: number }) {
    const { t } = useTranslation();
    const status = detail?.status || 'unknown';
    return <span data-account-availability={status} className={`account-availability availability-${status}`} title={readinessReason(detail, t, threshold)}>
        <span className="availability-dot" aria-hidden="true" />{t(`account_availability.${status}`)}
    </span>;
}
