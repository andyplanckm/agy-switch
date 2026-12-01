import { useCallback, useEffect, useMemo, useState } from 'react';
import { Check, DollarSign, Globe, Pencil, Plus, RefreshCw, RotateCcw, Search, Trash2, X } from 'lucide-react';
import { useTranslation } from 'react-i18next';
import { request as invoke } from '../../utils/request';
import { showToast } from '../common/ToastContainer';

export interface ApiPricingItem {
    model: string;
    display_name?: string;
    input: number;
    output: number;
    cached: number;
    cache_write?: number;
    custom?: boolean;
}

export interface ModelsDevSyncConfig {
    auto_sync_enabled: boolean;
    include_common_models: boolean;
    selected_models: string[];
    deleted_models: string[];
}

export interface ApiPricingSnapshot {
    parser_revision?: number;
    prices: ApiPricingItem[];
    fetched_at: number;
    stale: boolean;
    source: string;
    warning?: string | null;
    sync_config?: ModelsDevSyncConfig;
}

export interface ModelsDevCatalogItem {
    model: string;
    display_name: string;
    provider: string;
    input: number;
    output: number;
    cached: number;
    cache_write?: number;
}

const formatPriceRate = (value: number | undefined | null) => {
    if (value === undefined || value === null || !Number.isFinite(value)) return '—';
    if (value === 0) return '$0.00';
    if (value < 0.01) return `$${ Number(value.toFixed(4)) }`;
    if ( Number(value.toFixed(2)) === value ) return `$${value.toFixed(2)}`;
    return `$${ Number(value.toFixed(4)) }`;
};

export default function ModelPricingSettings() {
    const { t, i18n } = useTranslation();
    const [snapshot, setSnapshot] = useState<ApiPricingSnapshot | null>(null);
    const [syncing, setSyncing] = useState(false);
    const [searchQuery, setSearchQuery] = useState('');

    // Add / Edit form state
    const [editingModel, setEditingModel] = useState<string | null>(null);
    const [showEditor, setShowEditor] = useState(false);
    const [formModelId, setFormModelId] = useState('');
    const [formDisplayName, setFormDisplayName] = useState('');
    const [formInput, setFormInput] = useState('0');
    const [formOutput, setFormOutput] = useState('0');
    const [formCached, setFormCached] = useState('0');
    const [formCacheWrite, setFormCacheWrite] = useState('');

    // models.dev catalog modal/drawer state
    const [showCatalog, setShowCatalog] = useState(false);
    const [catalogLoading, setCatalogLoading] = useState(false);
    const [catalogItems, setCatalogItems] = useState<ModelsDevCatalogItem[]>([]);
    const [catalogSearch, setCatalogSearch] = useState('');
    const [catalogProvider, setCatalogProvider] = useState('all');
    const [selectedCatalogIds, setSelectedCatalogIds] = useState<string[]>([]);

    const loadPricing = useCallback(async () => {
        try {
            const data = await invoke<ApiPricingSnapshot>('get_api_pricing');
            setSnapshot(data);
        } catch {
            // Keep quiet if synthetic fixture doesn't provide pricing yet
        }
    }, []);

    useEffect(() => {
        void loadPricing();
    }, [loadPricing]);

    const autoSyncEnabled = snapshot?.sync_config?.auto_sync_enabled ?? true;
    const prices = snapshot?.prices ?? [];

    const filteredPrices = useMemo(() => {
        const q = searchQuery.trim().toLowerCase();
        if (!q) return prices;
        return prices.filter(item =>
            item.model.toLowerCase().includes(q) ||
            (item.display_name || '').toLowerCase().includes(q)
        );
    }, [prices, searchQuery]);

    const formatSyncTime = (fetchedAt: number | undefined) => {
        if (!fetchedAt) return t('model_pricing.never_synced', 'Not synced yet');
        const diffSec = Math.max(0, Math.floor(Date.now() / 1000) - fetchedAt);
        if (diffSec < 60) return t('model_pricing.synced_just_now', 'Just now');
        if (diffSec < 3600) {
            return t('model_pricing.synced_minutes_ago', {
                count: Math.max(1, Math.floor(diffSec / 60)),
                defaultValue: '{{count}}m ago',
            });
        }
        const locale = i18n.resolvedLanguage === 'zh' ? 'zh-CN' : 'en-US';
        return new Date(fetchedAt * 1000).toLocaleString(locale, {
            month: 'numeric',
            day: 'numeric',
            hour: '2-digit',
            minute: '2-digit',
        });
    };

    const handleToggleAutoSync = async () => {
        const next = !autoSyncEnabled;
        try {
            const updated = await invoke<ApiPricingSnapshot>('set_api_pricing_sync_config', {
                autoSyncEnabled: next,
                includeCommonModels: snapshot?.sync_config?.include_common_models ?? true,
            });
            setSnapshot(updated);
            showToast(
                next
                    ? t('model_pricing.auto_sync_on_toast', 'models.dev auto-sync enabled')
                    : t('model_pricing.auto_sync_off_toast', 'models.dev auto-sync disabled'),
                'success',
            );
        } catch (err) {
            showToast(String(err), 'error');
        }
    };

    const handleSyncNow = async () => {
        if (syncing) return;
        setSyncing(true);
        try {
            const updated = await invoke<ApiPricingSnapshot>('sync_api_pricing');
            setSnapshot(updated);
            showToast(
                t('model_pricing.sync_success', {
                    count: updated.prices.length,
                    defaultValue: 'Synced {{count}} model prices',
                }),
                'success',
            );
        } catch (err) {
            showToast(t('model_pricing.sync_failed', { error: String(err), defaultValue: 'Sync failed: {{error}}' }), 'error');
        } finally {
            setSyncing(false);
        }
    };

    const handleResetDefaults = async () => {
        try {
            const updated = await invoke<ApiPricingSnapshot>('reset_api_pricing');
            setSnapshot(updated);
            showToast(t('model_pricing.reset_success', 'Restored default model pricing'), 'success');
        } catch (err) {
            showToast(String(err), 'error');
        }
    };

    const openAddForm = () => {
        setEditingModel(null);
        setFormModelId('');
        setFormDisplayName('');
        setFormInput('1.00');
        setFormOutput('5.00');
        setFormCached('0.10');
        setFormCacheWrite('');
        setShowEditor(true);
        setShowCatalog(false);
    };

    const openEditForm = (item: ApiPricingItem) => {
        setEditingModel(item.model);
        setFormModelId(item.model);
        setFormDisplayName(item.display_name || item.model);
        setFormInput(String(item.input));
        setFormOutput(String(item.output));
        setFormCached(String(item.cached));
        setFormCacheWrite(item.cache_write !== undefined && item.cache_write !== null ? String(item.cache_write) : '');
        setShowEditor(true);
        setShowCatalog(false);
    };

    const handleSaveEntry = async () => {
        const model = formModelId.trim();
        const input = Number(formInput);
        const output = Number(formOutput);
        const cached = Number(formCached);
        const cacheWrite = formCacheWrite.trim() === '' ? undefined : Number(formCacheWrite);

        if (!model) {
            showToast(t('model_pricing.error_model_id', 'Model ID is required'), 'warning');
            return;
        }
        if (![input, output, cached].every(v => Number.isFinite(v) && v >= 0) || (cacheWrite !== undefined && (!Number.isFinite(cacheWrite) || cacheWrite < 0))) {
            showToast(t('model_pricing.error_invalid_rate', 'Enter valid non-negative prices'), 'warning');
            return;
        }

        try {
            const updated = await invoke<ApiPricingSnapshot>('upsert_model_pricing', {
                entry: {
                    model,
                    display_name: formDisplayName.trim() || model,
                    input,
                    output,
                    cached,
                    cache_write: cacheWrite && cacheWrite > 0 ? cacheWrite : undefined,
                    custom: true,
                },
            });
            setSnapshot(updated);
            setShowEditor(false);
            setEditingModel(null);
            showToast(t('model_pricing.saved_toast', 'Model pricing saved'), 'success');
        } catch (err) {
            showToast(String(err), 'error');
        }
    };

    const handleDeleteEntry = async (model: string) => {
        try {
            const updated = await invoke<ApiPricingSnapshot>('delete_model_pricing', { model });
            setSnapshot(updated);
            showToast(t('model_pricing.deleted_toast', 'Model pricing removed'), 'success');
        } catch (err) {
            showToast(String(err), 'error');
        }
    };

    const handleOpenCatalog = async () => {
        setShowCatalog(true);
        setShowEditor(false);
        setSelectedCatalogIds([]);
        if (catalogItems.length > 0) return;
        setCatalogLoading(true);
        try {
            const items = await invoke<ModelsDevCatalogItem[]>('get_models_dev_catalog');
            setCatalogItems(items);
        } catch (err) {
            showToast(String(err), 'error');
        } finally {
            setCatalogLoading(false);
        }
    };

    const catalogProviders = useMemo(() => {
        const set = new Set<string>();
        for (const item of catalogItems) {
            if (item.provider) set.add(item.provider);
        }
        return Array.from(set);
    }, [catalogItems]);

    const filteredCatalog = useMemo(() => {
        const q = catalogSearch.trim().toLowerCase();
        return catalogItems.filter(item => {
            if (catalogProvider !== 'all' && item.provider !== catalogProvider) return false;
            if (!q) return true;
            return (
                item.model.toLowerCase().includes(q) ||
                item.display_name.toLowerCase().includes(q) ||
                item.provider.toLowerCase().includes(q)
            );
        });
    }, [catalogItems, catalogProvider, catalogSearch]);

    const toggleCatalogSelection = (modelId: string) => {
        setSelectedCatalogIds(prev =>
            prev.includes(modelId) ? prev.filter(id => id !== modelId) : [...prev, modelId]
        );
    };

    const handleImportSelected = async () => {
        const chosen = catalogItems
            .filter(item => selectedCatalogIds.includes(item.model))
            .map(item => ({
                model: item.model,
                display_name: item.display_name,
                input: item.input,
                output: item.output,
                cached: item.cached,
                cache_write: item.cache_write,
                custom: true,
            }));
        if (chosen.length === 0) return;
        try {
            const updated = await invoke<ApiPricingSnapshot>('import_models_dev_pricing', {
                models: chosen,
            });
            setSnapshot(updated);
            setShowCatalog(false);
            setSelectedCatalogIds([]);
            showToast(
                t('model_pricing.imported_toast', {
                    count: chosen.length,
                    defaultValue: 'Imported {{count}} model prices from models.dev',
                }),
                'success',
            );
        } catch (err) {
            showToast(String(err), 'error');
        }
    };

    return (
        <div className="space-y-4" data-testid="model-pricing-settings">
            {/* 1. CC Switch 风格：models.dev 同步卡片 */}
            <section className="rounded-2xl border border-gray-200/80 bg-white p-4 sm:p-5 shadow-xs dark:border-slate-800 dark:bg-slate-900/80">
                <div className="flex flex-wrap items-center justify-between gap-3">
                    <div className="flex items-start gap-3 min-w-0">
                        <span className="flex h-9 w-9 shrink-0 items-center justify-center rounded-xl bg-blue-50 text-blue-600 dark:bg-blue-500/10 dark:text-blue-400">
                            <RefreshCw className={`h-4 w-4 ${syncing ? 'animate-spin' : ''}`} />
                        </span>
                        <div className="min-w-0">
                            <div className="flex flex-wrap items-center gap-2">
                                <h3 className="text-sm font-semibold text-gray-900 dark:text-gray-100">
                                    {t('model_pricing.sync_title')}
                                </h3>
                                <span
                                    className={`px-2 py-0.5 rounded-md text-xs font-medium ${
                                        autoSyncEnabled
                                            ? 'bg-emerald-50 text-emerald-700 dark:bg-emerald-900/30 dark:text-emerald-300'
                                            : 'bg-gray-100 text-gray-600 dark:bg-slate-800 dark:text-gray-400'
                                    }`}
                                >
                                    {autoSyncEnabled
                                        ? t('model_pricing.sync_enabled')
                                        : t('model_pricing.sync_disabled')}
                                </span>
                            </div>
                            <p className="mt-0.5 text-xs text-gray-500 dark:text-gray-400 leading-relaxed">
                                {t('model_pricing.sync_subtitle', {
                                    time: formatSyncTime(snapshot?.fetched_at),
                                })}
                            </p>
                        </div>
                    </div>

                    <div className="flex flex-wrap items-center gap-2">
                        <button
                            type="button"
                            role="switch"
                            aria-label={t('model_pricing.auto_sync_label')}
                            aria-checked={autoSyncEnabled}
                            onClick={() => void handleToggleAutoSync()}
                            className="shrink-0 rounded-full focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-blue-500"
                        >
                            <span
                                className={`relative inline-flex h-6 w-11 items-center rounded-full transition-colors ${
                                    autoSyncEnabled ? 'bg-orange-500 dark:bg-orange-500' : 'bg-gray-300 dark:bg-slate-600'
                                }`}
                            >
                                <span
                                    className={`inline-block h-5 w-5 transform rounded-full bg-white shadow-xs transition-transform ${
                                        autoSyncEnabled ? 'translate-x-[22px]' : 'translate-x-0.5'
                                    }`}
                                />
                            </span>
                        </button>
                        <button
                            type="button"
                            onClick={() => void handleOpenCatalog()}
                            className="px-2.5 py-1.5 text-xs font-medium rounded-lg border border-gray-200 dark:border-slate-700 bg-white dark:bg-slate-800 text-gray-700 dark:text-gray-200 hover:bg-gray-50 dark:hover:bg-slate-700 transition-colors"
                        >
                            {t('model_pricing.select_models')}
                        </button>
                        <button
                            type="button"
                            disabled={syncing}
                            onClick={() => void handleSyncNow()}
                            className="px-2.5 py-1.5 text-xs font-medium rounded-lg border border-gray-200 dark:border-slate-700 bg-white dark:bg-slate-800 text-gray-700 dark:text-gray-200 hover:bg-gray-50 dark:hover:bg-slate-700 transition-colors flex items-center gap-1.5 disabled:opacity-50"
                        >
                            <RefreshCw className={`h-3 w-3 text-blue-500 ${syncing ? 'animate-spin' : ''}`} />
                            <span>{syncing ? t('model_pricing.syncing') : t('model_pricing.sync_now')}</span>
                        </button>
                    </div>
                </div>
            </section>

            {/* 2. CC Switch 风格：模型定价列表卡片 */}
            <section className="rounded-2xl border border-gray-200/80 bg-white p-4 sm:p-5 shadow-xs dark:border-slate-800 dark:bg-slate-900/80 space-y-4">
                <div className="flex flex-wrap items-center justify-between gap-3 pb-3 border-b border-gray-100 dark:border-slate-800">
                    <div className="flex flex-wrap items-baseline gap-2 min-w-0">
                        <span className="flex items-center gap-1.5 text-sm font-semibold text-gray-900 dark:text-gray-100">
                            <DollarSign className="h-4 w-4 text-amber-500 shrink-0" />
                            <span>{t('model_pricing.table_title', { count: prices.length })}</span>
                        </span>
                        <span className="text-xs text-gray-400 dark:text-gray-500">
                            {t('model_pricing.unit_hint')}
                        </span>
                    </div>

                    <div className="flex flex-wrap items-center gap-2">
                        <button
                            type="button"
                            onClick={() => void handleOpenCatalog()}
                            className="px-2.5 py-1 text-xs font-medium rounded-lg border border-gray-200 dark:border-slate-700 bg-gray-50 dark:bg-slate-800 text-gray-600 dark:text-gray-300 hover:bg-gray-100 dark:hover:bg-slate-700 transition-colors flex items-center gap-1"
                        >
                            <Globe className="h-3 w-3 text-blue-500" />
                            <span>{t('model_pricing.import_from_models_dev')}</span>
                        </button>
                        <button
                            type="button"
                            onClick={openAddForm}
                            className="px-2.5 py-1 text-xs font-medium rounded-lg border border-gray-200 dark:border-slate-700 bg-gray-50 dark:bg-slate-800 text-gray-600 dark:text-gray-300 hover:bg-gray-100 dark:hover:bg-slate-700 transition-colors flex items-center gap-1"
                        >
                            <Plus className="h-3 w-3 text-emerald-500" />
                            <span>{t('model_pricing.add_pricing')}</span>
                        </button>
                        <button
                            type="button"
                            onClick={() => void handleResetDefaults()}
                            className="px-2.5 py-1 text-xs font-medium rounded-lg border border-gray-200 dark:border-slate-700 bg-gray-50 dark:bg-slate-800 text-gray-600 dark:text-gray-300 hover:bg-gray-100 dark:hover:bg-slate-700 transition-colors flex items-center gap-1"
                        >
                            <RotateCcw className="h-3 w-3 text-gray-500" />
                            <span>{t('model_pricing.reset_default')}</span>
                        </button>
                    </div>
                </div>

                {/* 搜索过滤栏 */}
                <div className="relative">
                    <Search className="pointer-events-none absolute left-3 top-1/2 h-3.5 w-3.5 -translate-y-1/2 text-gray-400" />
                    <input
                        type="text"
                        value={searchQuery}
                        onChange={e => setSearchQuery(e.target.value)}
                        placeholder={t('model_pricing.search_placeholder')}
                        aria-label={t('model_pricing.search_placeholder')}
                        className="w-full rounded-xl border border-gray-200/80 bg-gray-50/60 py-1.5 pl-8 pr-3 text-xs text-gray-800 placeholder-gray-400 focus:border-blue-500 focus:bg-white focus:outline-none dark:border-slate-700 dark:bg-slate-800/50 dark:text-gray-100"
                    />
                </div>

                {/* 从 models.dev 导入抽屉 */}
                {showCatalog && (
                    <div className="rounded-xl border border-blue-200/80 bg-blue-50/30 p-3.5 dark:border-blue-900/50 dark:bg-slate-800/60 space-y-3">
                        <div className="flex flex-wrap items-center justify-between gap-2">
                            <span className="text-xs font-semibold text-gray-800 dark:text-gray-100">
                                {t('model_pricing.catalog_title')}
                            </span>
                            <button
                                type="button"
                                onClick={() => setShowCatalog(false)}
                                aria-label={t('common.cancel')}
                                className="rounded-lg p-1 text-gray-400 hover:bg-gray-200/60 hover:text-gray-600 dark:hover:bg-slate-700"
                            >
                                <X className="h-3.5 w-3.5" />
                            </button>
                        </div>

                        <div className="flex flex-wrap gap-2">
                            <input
                                type="text"
                                value={catalogSearch}
                                onChange={e => setCatalogSearch(e.target.value)}
                                placeholder={t('model_pricing.catalog_search_placeholder')}
                                aria-label={t('model_pricing.catalog_search_placeholder')}
                                className="min-w-[140px] flex-1 rounded-lg border border-gray-200 bg-white px-2.5 py-1 text-xs text-gray-800 dark:border-slate-700 dark:bg-slate-900 dark:text-gray-100"
                            />
                            <select
                                value={catalogProvider}
                                onChange={e => setCatalogProvider(e.target.value)}
                                aria-label={t('model_pricing.catalog_provider')}
                                className="rounded-lg border border-gray-200 bg-white px-2.5 py-1 text-xs text-gray-700 dark:border-slate-700 dark:bg-slate-900 dark:text-gray-200"
                            >
                                <option value="all">{t('model_pricing.all_providers')}</option>
                                {catalogProviders.map(provider => (
                                    <option key={provider} value={provider}>{provider}</option>
                                ))}
                            </select>
                        </div>

                        <div className="max-h-52 overflow-y-auto divide-y divide-gray-100 dark:divide-slate-700/60 rounded-lg border border-gray-200/70 bg-white dark:border-slate-700 dark:bg-slate-900/80">
                            {catalogLoading ? (
                                <div className="p-4 text-center text-xs text-gray-400">
                                    {t('model_pricing.catalog_loading')}
                                </div>
                            ) : filteredCatalog.length === 0 ? (
                                <div className="p-4 text-center text-xs text-gray-400">
                                    {t('model_pricing.no_matching_models')}
                                </div>
                            ) : (
                                filteredCatalog.slice(0, 120).map(item => {
                                    const checked = selectedCatalogIds.includes(item.model);
                                    return (
                                        <label
                                            key={`${item.provider}-${item.model}`}
                                            className="flex flex-wrap items-center justify-between gap-2 px-3 py-2 text-xs cursor-pointer hover:bg-gray-50 dark:hover:bg-slate-800/60"
                                        >
                                            <div className="flex items-center gap-2 min-w-0">
                                                <input
                                                    type="checkbox"
                                                    checked={checked}
                                                    onChange={() => toggleCatalogSelection(item.model)}
                                                    className="checkbox checkbox-xs checkbox-primary"
                                                />
                                                <div className="min-w-0">
                                                    <span className="font-medium text-gray-800 dark:text-gray-200 break-all">
                                                        {item.display_name}
                                                    </span>{' '}
                                                    <span className="font-mono text-[11px] text-gray-400 break-all">
                                                        {item.model}
                                                    </span>
                                                </div>
                                            </div>
                                            <div className="flex items-center gap-2 text-[11px] font-mono text-gray-500 dark:text-gray-400 shrink-0">
                                                <span className="rounded bg-gray-100 px-1.5 py-0.5 text-[10px] font-sans text-gray-600 dark:bg-slate-800 dark:text-gray-300">
                                                    {item.provider}
                                                </span>
                                                <span>{formatPriceRate(item.input)} / {formatPriceRate(item.output)}</span>
                                            </div>
                                        </label>
                                    );
                                })
                            )}
                        </div>

                        <div className="flex flex-wrap items-center justify-end gap-2">
                            <button
                                type="button"
                                onClick={() => setShowCatalog(false)}
                                className="rounded-lg border border-gray-200 bg-white px-3 py-1 text-xs font-medium text-gray-600 hover:bg-gray-50 dark:border-slate-700 dark:bg-slate-800 dark:text-gray-300"
                            >
                                {t('common.cancel')}
                            </button>
                            <button
                                type="button"
                                disabled={selectedCatalogIds.length === 0}
                                onClick={() => void handleImportSelected()}
                                className="rounded-lg bg-blue-600 px-3 py-1 text-xs font-medium text-white hover:bg-blue-700 disabled:opacity-50 flex items-center gap-1"
                            >
                                <Check className="h-3.5 w-3.5" />
                                <span>{t('model_pricing.confirm_import', { count: selectedCatalogIds.length })}</span>
                            </button>
                        </div>
                    </div>
                )}

                {/* 新增 / 编辑定价表单 */}
                {showEditor && (
                    <div className="rounded-xl border border-amber-200/80 bg-amber-50/30 p-3.5 dark:border-amber-900/50 dark:bg-slate-800/60 space-y-3">
                        <div className="flex flex-wrap items-center justify-between gap-2">
                            <span className="text-xs font-semibold text-gray-800 dark:text-gray-100">
                                {editingModel ? t('model_pricing.edit_title') : t('model_pricing.add_title')}
                            </span>
                            <button
                                type="button"
                                onClick={() => setShowEditor(false)}
                                aria-label={t('common.cancel')}
                                className="rounded-lg p-1 text-gray-400 hover:bg-gray-200/60 hover:text-gray-600 dark:hover:bg-slate-700"
                            >
                                <X className="h-3.5 w-3.5" />
                            </button>
                        </div>

                        <div className="grid grid-cols-1 sm:grid-cols-2 gap-2.5">
                            <div>
                                <label className="block text-[11px] font-medium text-gray-600 dark:text-gray-300 mb-1">
                                    {t('model_pricing.field_model_id')}
                                </label>
                                <input
                                    type="text"
                                    value={formModelId}
                                    onChange={e => setFormModelId(e.target.value)}
                                    placeholder="claude-opus-5-5"
                                    aria-label={t('model_pricing.field_model_id')}
                                    className="w-full rounded-lg border border-gray-200 bg-white px-2.5 py-1 text-xs font-mono text-gray-800 dark:border-slate-700 dark:bg-slate-900 dark:text-gray-100"
                                />
                            </div>
                            <div>
                                <label className="block text-[11px] font-medium text-gray-600 dark:text-gray-300 mb-1">
                                    {t('model_pricing.field_display_name')}
                                </label>
                                <input
                                    type="text"
                                    value={formDisplayName}
                                    onChange={e => setFormDisplayName(e.target.value)}
                                    placeholder="Claude Opus 5.5"
                                    aria-label={t('model_pricing.field_display_name')}
                                    className="w-full rounded-lg border border-gray-200 bg-white px-2.5 py-1 text-xs text-gray-800 dark:border-slate-700 dark:bg-slate-900 dark:text-gray-100"
                                />
                            </div>
                        </div>

                        <div className="grid grid-cols-2 sm:grid-cols-4 gap-2.5">
                            <div>
                                <label className="block text-[11px] font-medium text-gray-600 dark:text-gray-300 mb-1">
                                    {t('model_pricing.col_input')} ($/M)
                                </label>
                                <input
                                    type="number"
                                    step="any"
                                    min="0"
                                    value={formInput}
                                    onChange={e => setFormInput(e.target.value)}
                                    aria-label={t('model_pricing.col_input')}
                                    className="w-full rounded-lg border border-gray-200 bg-white px-2.5 py-1 text-xs font-mono text-gray-800 dark:border-slate-700 dark:bg-slate-900 dark:text-gray-100"
                                />
                            </div>
                            <div>
                                <label className="block text-[11px] font-medium text-gray-600 dark:text-gray-300 mb-1">
                                    {t('model_pricing.col_output')} ($/M)
                                </label>
                                <input
                                    type="number"
                                    step="any"
                                    min="0"
                                    value={formOutput}
                                    onChange={e => setFormOutput(e.target.value)}
                                    aria-label={t('model_pricing.col_output')}
                                    className="w-full rounded-lg border border-gray-200 bg-white px-2.5 py-1 text-xs font-mono text-gray-800 dark:border-slate-700 dark:bg-slate-900 dark:text-gray-100"
                                />
                            </div>
                            <div>
                                <label className="block text-[11px] font-medium text-gray-600 dark:text-gray-300 mb-1">
                                    {t('model_pricing.col_cache_read')} ($/M)
                                </label>
                                <input
                                    type="number"
                                    step="any"
                                    min="0"
                                    value={formCached}
                                    onChange={e => setFormCached(e.target.value)}
                                    aria-label={t('model_pricing.col_cache_read')}
                                    className="w-full rounded-lg border border-gray-200 bg-white px-2.5 py-1 text-xs font-mono text-gray-800 dark:border-slate-700 dark:bg-slate-900 dark:text-gray-100"
                                />
                            </div>
                            <div>
                                <label className="block text-[11px] font-medium text-gray-600 dark:text-gray-300 mb-1">
                                    {t('model_pricing.col_cache_write')} ($/M)
                                </label>
                                <input
                                    type="number"
                                    step="any"
                                    min="0"
                                    value={formCacheWrite}
                                    onChange={e => setFormCacheWrite(e.target.value)}
                                    placeholder="0.00"
                                    aria-label={t('model_pricing.col_cache_write')}
                                    className="w-full rounded-lg border border-gray-200 bg-white px-2.5 py-1 text-xs font-mono text-gray-800 dark:border-slate-700 dark:bg-slate-900 dark:text-gray-100"
                                />
                            </div>
                        </div>

                        <div className="flex flex-wrap items-center justify-end gap-2">
                            <button
                                type="button"
                                onClick={() => setShowEditor(false)}
                                className="rounded-lg border border-gray-200 bg-white px-3 py-1 text-xs font-medium text-gray-600 hover:bg-gray-50 dark:border-slate-700 dark:bg-slate-800 dark:text-gray-300"
                            >
                                {t('common.cancel')}
                            </button>
                            <button
                                type="button"
                                onClick={() => void handleSaveEntry()}
                                className="rounded-lg bg-blue-600 px-3 py-1 text-xs font-medium text-white hover:bg-blue-700 flex items-center gap-1"
                            >
                                <Check className="h-3.5 w-3.5" />
                                <span>{t('common.save')}</span>
                            </button>
                        </div>
                    </div>
                )}

                {/* 表头 + 列表（自适应布局，兼容桌面多列与窄屏窗口） */}
                <div className="rounded-xl border border-gray-200/70 dark:border-slate-800 overflow-hidden">
                    <div className="hidden sm:grid sm:grid-cols-[minmax(0,2.3fr)_repeat(4,minmax(0,0.85fr))_68px] items-center gap-2 bg-gray-50/90 dark:bg-slate-800/70 px-3.5 py-2 text-[11px] font-medium text-gray-500 dark:text-gray-400 border-b border-gray-200/70 dark:border-slate-800">
                        <div>{t('model_pricing.col_model')}</div>
                        <div>{t('model_pricing.col_input')}</div>
                        <div>{t('model_pricing.col_output')}</div>
                        <div>{t('model_pricing.col_cache_read')}</div>
                        <div>{t('model_pricing.col_cache_write')}</div>
                        <div className="text-right">{t('model_pricing.col_actions')}</div>
                    </div>

                    <div className="max-h-80 overflow-y-auto divide-y divide-gray-100 dark:divide-slate-800/80">
                        {filteredPrices.length === 0 ? (
                            <div className="py-6 text-center text-xs text-gray-400 dark:text-gray-500">
                                {t('model_pricing.no_matching_models')}
                            </div>
                        ) : (
                            filteredPrices.map(item => (
                                <div
                                    key={item.model}
                                    className="grid grid-cols-1 gap-1.5 sm:grid-cols-[minmax(0,2.3fr)_repeat(4,minmax(0,0.85fr))_68px] sm:items-center sm:gap-2 px-3.5 py-2.5 text-xs hover:bg-gray-50/70 dark:hover:bg-slate-800/40 transition-colors"
                                >
                                    <div className="min-w-0 flex flex-wrap items-baseline gap-x-1.5 gap-y-0.5">
                                        <span className="font-semibold text-gray-800 dark:text-gray-100 truncate" title={item.display_name || item.model}>
                                            {item.display_name || item.model}
                                        </span>
                                        <span className="font-mono text-[11px] text-gray-400 dark:text-gray-500 truncate" title={item.model}>
                                            {item.model}
                                        </span>
                                        {item.custom && (
                                            <span className="rounded bg-blue-50 px-1.5 py-0.2 text-[10px] font-medium text-blue-600 dark:bg-blue-900/30 dark:text-blue-300">
                                                {t('model_pricing.custom_badge')}
                                            </span>
                                        )}
                                    </div>

                                    <div className="flex flex-wrap items-center justify-between gap-2 sm:contents">
                                        <div className="flex flex-wrap items-center gap-x-3 gap-y-1 sm:contents font-mono text-gray-700 dark:text-gray-300">
                                            <span>
                                                <span className="sm:hidden text-[10px] font-sans text-gray-400 mr-1">{t('model_pricing.col_input')}:</span>
                                                {formatPriceRate(item.input)}
                                            </span>
                                            <span>
                                                <span className="sm:hidden text-[10px] font-sans text-gray-400 mr-1">{t('model_pricing.col_output')}:</span>
                                                {formatPriceRate(item.output)}
                                            </span>
                                            <span>
                                                <span className="sm:hidden text-[10px] font-sans text-gray-400 mr-1">{t('model_pricing.col_cache_read')}:</span>
                                                {formatPriceRate(item.cached)}
                                            </span>
                                            <span>
                                                <span className="sm:hidden text-[10px] font-sans text-gray-400 mr-1">{t('model_pricing.col_cache_write')}:</span>
                                                {formatPriceRate(item.cache_write)}
                                            </span>
                                        </div>

                                        <div className="flex items-center justify-end gap-1 shrink-0">
                                            <button
                                                type="button"
                                                onClick={() => openEditForm(item)}
                                                aria-label={t('model_pricing.edit_model', { model: item.display_name || item.model })}
                                                title={t('model_pricing.edit_model', { model: item.display_name || item.model })}
                                                className="rounded-lg p-1 text-gray-400 hover:bg-gray-200/60 hover:text-blue-600 dark:hover:bg-slate-700 dark:hover:text-blue-400 transition-colors"
                                            >
                                                <Pencil className="h-3.5 w-3.5" />
                                            </button>
                                            <button
                                                type="button"
                                                onClick={() => void handleDeleteEntry(item.model)}
                                                aria-label={t('model_pricing.delete_model', { model: item.display_name || item.model })}
                                                title={t('model_pricing.delete_model', { model: item.display_name || item.model })}
                                                className="rounded-lg p-1 text-gray-400 hover:bg-red-50 hover:text-red-600 dark:hover:bg-red-950/40 dark:hover:text-red-400 transition-colors"
                                            >
                                                <Trash2 className="h-3.5 w-3.5" />
                                            </button>
                                        </div>
                                    </div>
                                </div>
                            ))
                        )}
                    </div>
                </div>

                <p className="text-xs text-gray-500 dark:text-gray-400 leading-relaxed">
                    {t('model_pricing.footer_hint')}
                </p>
            </section>
        </div>
    );
}
