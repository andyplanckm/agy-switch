import {
  Activity,
  Download,
  Calendar,
  Clock,
  Eye,
  EyeOff,
  Gauge,
  LayoutGrid,
  List,
  RefreshCw,
  Search,
  Trash2,
  Ban,
  CheckCircle2,
  Rows3,
  Users,
} from "lucide-react";
import { useEffect, useMemo, useRef, useState, useCallback } from "react";
import { listen } from "@tauri-apps/api/event";
import { request } from "../utils/request";
import type { BucketValuation, QuotaValuationResponse } from "../utils/quotaValuation";
import AccountGrid from "../components/accounts/AccountGrid";
import AccountTable from "../components/accounts/AccountTable";
import AddAccountDialog from "../components/accounts/AddAccountDialog";
import QuotaCycleModal from "../components/accounts/QuotaCycleModal";
import ModalDialog from "../components/common/ModalDialog";
import Pagination from "../components/common/Pagination";
import { showToast } from "../components/common/ToastContainer";
import { useAccountStore } from "../stores/useAccountStore";
import { cn } from "../utils/cn";
import { useTranslation } from "react-i18next";
import { save } from "@tauri-apps/plugin-dialog";
import { format } from "date-fns";
import { refreshAccountProfile, saveAccountExport, fetchAccountQuota } from "../services/accountService";
import type { Account } from "../types/account";
import { getAccountTier, type AccountTier } from "../utils/accountTier";
import { useConfigStore } from '../stores/useConfigStore';
import { useDashboardOverview } from '../hooks/useDashboardOverview';
import { dashboardAccountDetails } from '../utils/dashboardOverview';
import { DEFAULT_MENU_BAR_PREFERENCES } from '../types/config';
import '../components/accounts/AccountViews.css';
import '../components/accounts/AccountReadable.css';
import AccountSelection from '../components/accounts/AccountSelection';
import { invalidateAccountAvatar } from '../components/accounts/AccountAvatar';
import ArgonPoolSummary from '../components/accounts/ArgonPoolSummary';
import { maskEmail, usePrivacyMode } from '../utils/privacy';

type FilterType = "all" | AccountTier;
type ViewMode = "list" | "grid" | "compact";
export type QuotaWindow = "all" | "5h" | "weekly";


function Accounts() {
  const { t } = useTranslation();
  const config = useConfigStore(state => state.config);
  const accountData = useDashboardOverview(Boolean(config));
  const quotaPreferences = useMemo(() => ({ ...DEFAULT_MENU_BAR_PREFERENCES, ...config?.menu_bar }), [config?.menu_bar]);
  const requestedReserve = accountData.reserve ?? config?.quota_protection.threshold_percentage ?? 10;
  const reserve = Number.isFinite(requestedReserve) && requestedReserve >= 1 && requestedReserve <= 99 ? requestedReserve : 10;
  const details = useMemo(() => accountData.snapshot ? dashboardAccountDetails(accountData.snapshot, quotaPreferences, accountData.now, config?.refresh_interval, reserve) : [],
    [accountData.snapshot, quotaPreferences, accountData.now, config?.refresh_interval, reserve]);
  const statusById = useMemo(() => new Map(details.map(detail => [detail.view.account.id, detail])), [details]);
  const {
    accounts,
    currentAccount,
    fetchAccounts,
    fetchCurrentAccount,
    addAccount,
    deleteAccounts,
    switchAccount,
    loading,
    refreshQuota,
    reorderAccounts,
    updateAccountLabel,
    toggleAccountDisabled,
    setAccountsDisabled,
  } = useAccountStore();
  const [valuationsMap, setValuationsMap] = useState<Record<string, BucketValuation[]>>({});
  const [searchQuery, setSearchQuery] = useState('');
  const [filter, setFilter] = useState<FilterType>('all');
  const [isSearchExpanded, setIsSearchExpanded] = useState(false);
  const searchInputRef = useRef<HTMLInputElement>(null);
  const [privacyMode, togglePrivacyMode] = usePrivacyMode();
  const [viewMode, setViewMode] = useState<ViewMode>(() => {
    const saved = localStorage.getItem('accounts_view_mode');
    return (saved === 'list' || saved === 'grid' || saved === 'compact') ? saved : 'grid';
  });

  const [quotaWindow, setQuotaWindow] = useState<QuotaWindow>(() => {
    const saved = localStorage.getItem('accounts_quota_window');
    return (saved === 'all' || saved === '5h' || saved === 'weekly') ? saved : 'all';
  });
  const [gridColumns, setGridColumns] = useState(() => {
    const saved = Number(localStorage.getItem('accounts_grid_columns'));
    return [2, 3, 4, 5].includes(saved) ? saved : 4;
  });
  useEffect(() => { localStorage.setItem('accounts_grid_columns', String(gridColumns)); }, [gridColumns]);

  // Save view mode preference
  useEffect(() => {
    localStorage.setItem('accounts_view_mode', viewMode);
  }, [viewMode]);

  // Save quota window preference
  useEffect(() => {
    localStorage.setItem('accounts_quota_window', quotaWindow);
  }, [quotaWindow]);
  const [selectedIds, setSelectedIds] = useState<Set<string>>(new Set());
  const [isBatchDelete, setIsBatchDelete] = useState(false);
  const [accountToDelete, setAccountToDelete] = useState<Account | null>(null);
  const [accountToEditLabel, setAccountToEditLabel] = useState<Account | null>(null);
  const [labelDraft, setLabelDraft] = useState('');
  const [isSavingLabel, setIsSavingLabel] = useState(false);
  const [isRefreshingProfile, setIsRefreshingProfile] = useState(false);
  const [refreshingIds, setRefreshingIds] = useState<Set<string>>(new Set());
  const [isCycleModalOpen, setIsCycleModalOpen] = useState(false);
  const [cycleModalAccountId, setCycleModalAccountId] = useState<string | undefined>(undefined);
  const [cycleModalTab, setCycleModalTab] = useState<'meter' | 'cycles' | 'calibration' | undefined>(undefined);
  const containerRef = useRef<HTMLDivElement>(null);
  const [containerSize, setContainerSize] = useState({ width: 0, height: 0 });
  const columnCapacity = Math.max(1, Math.min(5, Math.floor((containerSize.width + 12) / 212) || 1));
  const displayedColumns = Math.min(gridColumns, columnCapacity);
  const responsiveColumns = Math.max(1, Math.min(displayedColumns, accounts.length || displayedColumns));
  const accountsLayoutMode = viewMode === 'grid' && responsiveColumns <= 2
    ? 'dual'
    : viewMode === 'grid' && responsiveColumns >= 4
      ? 'wide'
      : 'standard';

  useEffect(() => {
    document.documentElement.dataset.accountsLayout = accountsLayoutMode;
    return () => {
      delete document.documentElement.dataset.accountsLayout;
    };
  }, [accountsLayoutMode]);

  useEffect(() => {
    if (!containerRef.current) return;
    const resizeObserver = new ResizeObserver((entries) => {
      for (let entry of entries) {
        setContainerSize({
          width: entry.contentRect.width,
          height: entry.contentRect.height,
        });
      }
    });
    resizeObserver.observe(containerRef.current);
    return () => resizeObserver.disconnect();
  }, []);

  // Pagination State
  const [currentPage, setCurrentPage] = useState(1);
  const [localPageSize, setLocalPageSize] = useState<number | null>(() => {
    const saved = localStorage.getItem("accounts_page_size");
    return saved ? parseInt(saved) : null;
  }); // 本地分页大小状态

  // Save page size preference
  useEffect(() => {
    if (localPageSize !== null) {
      localStorage.setItem("accounts_page_size", localPageSize.toString());
    }
  }, [localPageSize]);

  // 动态计算分页条数
  const ITEMS_PER_PAGE = useMemo(() => {
    // 优先使用本地设置的分页大小
    if (localPageSize && localPageSize > 0) {
      return localPageSize;
    }
    if (viewMode === 'grid') return Math.max(responsiveColumns * 2, 6);

    // Compact rows retain the existing page-size preference.
    if (viewMode !== 'list') return 20;
    if (!containerSize.height) return 10;
    const valuationEnabled = config?.quota_valuation?.enabled !== false;
    const rowHeight = valuationEnabled ? 96 : 72;
    return Math.max(10, Math.floor((containerSize.height - 36) / rowHeight));
  }, [localPageSize, containerSize, viewMode, responsiveColumns, config?.quota_valuation?.enabled]);
  useEffect(() => { if (viewMode === 'grid') setCurrentPage(1); }, [gridColumns, viewMode]);

  const fetchValuations = useCallback(async () => {
    try {
      const res = await request<QuotaValuationResponse>('get_account_quota_valuations');
      if (res?.accounts) {
        const map: Record<string, BucketValuation[]> = {};
        for (const item of res.accounts) {
          map[item.account_id] = item.buckets;
        }
        setValuationsMap(map);
      }
    } catch {
      // 容错降级
    }
  }, []);

  useEffect(() => {
    void fetchValuations();
  }, [fetchValuations, accounts, config?.quota_valuation]);

  useEffect(() => {
    let unlisten: (() => void) | undefined;
    listen('accounts://refreshed', () => {
      void fetchValuations();
    }).then((fn) => {
      unlisten = fn;
    }).catch(() => {});
    return () => {
      unlisten?.();
    };
  }, [fetchValuations]);

  useEffect(() => {
    fetchAccounts();
    fetchCurrentAccount();
  }, [fetchAccounts, fetchCurrentAccount]);
  useEffect(() => { void accountData.refresh(); }, [accounts, accountData.refresh]);

  // Reset pagination when view mode changes to avoid empty pages or confusion
  useEffect(() => {
    setCurrentPage(1);
  }, [viewMode]);

  // 搜索过滤逻辑
  const searchedAccounts = useMemo(() => {
    if (!searchQuery) return accounts;
    const lowQuery = searchQuery.toLowerCase();
    return accounts.filter((a) => `${a.email} ${a.name || ''} ${a.custom_label || ''}`.toLowerCase().includes(lowQuery));
  }, [accounts, searchQuery]);

  // 计算各筛选状态下的数量 (基于搜索结果)
  const filterCounts = useMemo(() => {
    const counts = { all: searchedAccounts.length, pro: 0, ultra: 0, free: 0, unknown: 0 };
    searchedAccounts.forEach(account => { counts[getAccountTier(account)]++; });
    return counts;
  }, [searchedAccounts]);

  // 过滤和搜索最终结果
  const filteredAccounts = useMemo(() => {
    return filter === "all" ? searchedAccounts
      : searchedAccounts.filter(account => getAccountTier(account) === filter);
  }, [searchedAccounts, filter]);

  // Pagination Logic
  const paginatedAccounts = useMemo(() => {
    const startIndex = (currentPage - 1) * ITEMS_PER_PAGE;
    return filteredAccounts.slice(startIndex, startIndex + ITEMS_PER_PAGE);
  }, [filteredAccounts, currentPage, ITEMS_PER_PAGE]);
  useEffect(() => { setCurrentPage(page => Math.min(page, Math.max(1, Math.ceil(filteredAccounts.length / ITEMS_PER_PAGE)))); }, [filteredAccounts.length, ITEMS_PER_PAGE]);

  const handlePageChange = (page: number) => {
    setCurrentPage(page);
  };

  // 清空选择当过滤改变 并重置分页
  useEffect(() => {
    setSelectedIds(new Set());
    setCurrentPage(1);
  }, [filter, searchQuery]);

  const handleToggleSelect = (id: string) => {
    const newSet = new Set(selectedIds);
    if (newSet.has(id)) {
      newSet.delete(id);
    } else {
      newSet.add(id);
    }
    setSelectedIds(newSet);
  };

  const handleToggleAll = () => {
    // 全选当前页的所有项
    const currentIds = paginatedAccounts.map((a) => a.id);
    const allSelected = currentIds.every((id) => selectedIds.has(id));

    const newSet = new Set(selectedIds);
    if (allSelected) {
      currentIds.forEach((id) => newSet.delete(id));
    } else {
      currentIds.forEach((id) => newSet.add(id));
    }
    setSelectedIds(newSet);
  };

  const handleAddAccount = async (email: string, refreshToken: string) => {
    await addAccount(email, refreshToken);
  };

  const [switchingAccountId, setSwitchingAccountId] = useState<string | null>(
    null,
  );

  const handleSwitch = async (accountId: string) => {
    if (loading || switchingAccountId) return;

    setSwitchingAccountId(accountId);
    try {
      await switchAccount(accountId, 'app');
      showToast(t("common.success"), "success");
    } catch (error) {
      console.error("[Accounts] Switch failed:", error);
      showToast(`${t("common.error")}: ${error}`, "error");
    } finally {
      // Add a small delay for smoother UX
      setTimeout(() => {
        setSwitchingAccountId(null);
      }, 500);
    }
  };

  const handleExport = async (ids: string[]) => {
    try {
      const path = await save({ defaultPath: `antigravity-accounts-${format(new Date(), 'yyyy-MM-dd_HH-mm-ss')}.json`, filters: [{ name: 'JSON', extensions: ['json'] }], title: t('accounts.export_account') });
      if (!path) return;
      const count = await saveAccountExport(ids, path);
      showToast(t('accounts.export_success', { count }), 'success');
    } catch (error) { showToast(t('accounts.export_failed', { error: String(error) }), 'error'); }
  };

  const handleRefresh = async (accountId: string) => {
    setRefreshingIds((prev) => {
      const next = new Set(prev);
      next.add(accountId);
      return next;
    });
    try {
      await refreshQuota(accountId);
      showToast(t("common.success"), "success");
    } catch (error) {
      showToast(`${t("common.error")}: ${error}`, "error");
    } finally {
      setRefreshingIds((prev) => {
        const next = new Set(prev);
        next.delete(accountId);
        return next;
      });
    }
  };

  const handleBatchDelete = () => {
    if (selectedIds.size === 0) return;
    setIsBatchDelete(true);
  };

  const handleToggleDisabled = async (accountId: string) => {
    try {
      const nextDisabled = await toggleAccountDisabled(accountId);
      showToast(t(nextDisabled ? 'accounts.account_disabled_toast' : 'accounts.account_enabled_toast'), 'success');
      await accountData.refresh();
    } catch (error) {
      console.error('[Accounts] Toggle disabled failed:', error);
      showToast(`${t('common.error')}: ${error}`, 'error');
    }
  };

  const handleBatchSetDisabled = async (disabled: boolean) => {
    if (selectedIds.size === 0) return;
    const ids = Array.from(selectedIds);
    try {
      await setAccountsDisabled(ids, disabled);
      showToast(
        t(disabled ? 'accounts.batch_disabled_toast' : 'accounts.batch_enabled_toast', { count: ids.length }),
        'success'
      );
      setSelectedIds(new Set());
      await accountData.refresh();
    } catch (error) {
      console.error('[Accounts] Batch set disabled failed:', error);
      showToast(`${t('common.error')}: ${error}`, 'error');
    }
  };

  const handleDelete = (accountId: string) => {
    const account = accounts.find((item) => item.id === accountId);
    if (account) setAccountToDelete(account);
  };

  const handleEditLabel = (accountId: string) => {
    const account = accounts.find((item) => item.id === accountId);
    if (!account) return;
    setAccountToEditLabel(account);
    setLabelDraft(account.custom_label || '');
  };

  const cancelEditLabel = () => {
    if (isSavingLabel) return;
    setAccountToEditLabel(null);
    setLabelDraft('');
  };

  const executeUpdateLabel = async () => {
    if (isRefreshingProfile) return;
    if (!accountToEditLabel || isSavingLabel) return;
    setIsSavingLabel(true);
    try {
      await updateAccountLabel(accountToEditLabel.id, labelDraft.trim());
      showToast(t('accounts.remark_updated', '备注已更新'), 'success');
      setAccountToEditLabel(null);
      setLabelDraft('');
    } catch (error) {
      console.error('[Accounts] Update remark failed:', error);
      showToast(`${t('common.error')}: ${error}`, 'error');
    } finally {
      setIsSavingLabel(false);
    }
  };

  const handleRefreshProfile = async () => {
    if (!accountToEditLabel || isRefreshingProfile || isSavingLabel) return;
    const id = accountToEditLabel.id;
    setIsRefreshingProfile(true);
    try {
      const result = await refreshAccountProfile(id);
      invalidateAccountAvatar(id);
      await fetchAccounts();
      await accountData.refresh();
      setAccountToEditLabel(current => current?.id === id ? { ...current, name: result.name ?? current.name } : current);
      showToast(t(result.avatar_updated ? 'accounts.profile_refresh.success' : 'accounts.profile_refresh.partial'), result.avatar_updated ? 'success' : 'info');
    } catch (error) {
      showToast(t(`accounts.profile_refresh.errors.${String(error)}`, { defaultValue: t('accounts.profile_refresh.failed') }), 'error');
    } finally { setIsRefreshingProfile(false); }
  };

  const executeDelete = async () => {
    if (!accountToDelete) return;
    const accountId = accountToDelete.id;
    setAccountToDelete(null);
    try {
      await deleteAccounts([accountId]);
      setSelectedIds((prev) => {
        const next = new Set(prev);
        next.delete(accountId);
        return next;
      });
      showToast(t("common.success"), "success");
    } catch (error) {
      console.error("[Accounts] Delete failed:", error);
      showToast(`${t("common.error")}: ${error}`, "error");
    } finally {
      // no-op
    }
  };

  const executeBatchDelete = async () => {
    setIsBatchDelete(false);
    try {
      const ids = Array.from(selectedIds);
      console.log("[Accounts] Batch deleting:", ids);
      await deleteAccounts(ids);
      setSelectedIds(new Set());
      console.log("[Accounts] Batch delete success");
      showToast(t("common.success"), "success");
    } catch (error) {
      console.error("[Accounts] Batch delete failed:", error);
      showToast(`${t("common.error")}: ${error}`, "error");
    }
  };

  const [isRefreshing, setIsRefreshing] = useState(false);
  const [isRefreshConfirmOpen, setIsRefreshConfirmOpen] = useState(false);

  const handleRefreshClick = () => {
    setIsRefreshConfirmOpen(true);
  };

  const executeRefresh = async () => {
    setIsRefreshConfirmOpen(false);
    setIsRefreshing(true);
    try {
      const isBatch = selectedIds.size > 0;
      let successCount = 0;
      let failedCount = 0;
      const details: string[] = [];

      if (isBatch) {
        // 批量刷新选中
        const ids = Array.from(selectedIds);
        setRefreshingIds(new Set(ids));

        // 直接调用服务层逐个刷新，整批完成后一次性同步账号列表；
        // 避免每个账号完成都触发一次全量 fetchAccounts。
        const results = await Promise.allSettled(
          ids.map((id) => fetchAccountQuota(id)),
        );
        await fetchAccounts();

        results.forEach((result, index) => {
          const id = ids[index];
          const email = accounts.find((a) => a.id === id)?.email || id;
          if (result.status === "fulfilled") {
            successCount++;
          } else {
            failedCount++;
            details.push(`${email}: ${result.reason}`);
          }
        });
      } else {
        // 刷新所有
        setRefreshingIds(new Set(accounts.map((a) => a.id)));
        const stats = await useAccountStore.getState().refreshAllQuotas();
        if (stats) {
          successCount = stats.success;
          failedCount = stats.failed;
          details.push(...stats.details);
        }
      }

      if (failedCount === 0) {
        showToast(
          t("accounts.refresh_selected", { count: successCount }),
          "success",
        );
      } else {
        showToast(
          `${t("common.success")}: ${successCount}, ${t("common.error")}: ${failedCount}`,
          "warning",
        );
        if (details.length > 0) {
          console.warn("Refresh failures:", details);
        }
      }
    } catch (error) {
      showToast(`${t("common.error")}: ${error}`, "error");
    } finally {
      setIsRefreshing(false);
      setRefreshingIds(new Set());
    }
  };

  return (
    <div
      data-account-view={viewMode}
      className={`account-page ${accountsLayoutMode === 'dual' ? 'is-dual-centered' : accountsLayoutMode === 'wide' ? 'is-wide-grid' : ''} h-full flex flex-col gap-2 mx-auto w-full`}
    >
      {/* 第一行：页面标题 + 全局/批量操作按钮 */}
      <div className="accounts-heading">
        <div className="flex flex-wrap items-baseline gap-x-2.5 gap-y-0.5 min-w-0">
          <h1><Users size={19} />{t('nav.accounts')}</h1>
          <p>{t('accounts.layout.subtitle', { count: accounts.length })}</p>
        </div>

        <div className="flex flex-wrap items-center gap-1.5 shrink-0 ml-auto">
          {viewMode === 'grid' && (
            <div className="h-[34px] flex items-center gap-1 bg-gray-100 dark:bg-base-200 px-2.5 rounded-lg text-xs text-gray-500 dark:text-gray-400" title={t('accounts.layout.columns_hint')}>
              <span className="hidden sm:inline">{t('accounts.layout.columns_label')}</span>
              <select
                aria-label={t('accounts.layout.columns_label')}
                className="bg-transparent font-medium text-gray-700 dark:text-gray-300 focus:outline-none cursor-pointer"
                value={displayedColumns}
                onChange={event => setGridColumns(Number(event.target.value))}
              >
                {(columnCapacity === 1 ? [1, 2, 3, 4, 5] : [2, 3, 4, 5]).map(columns => (
                  <option key={columns} value={columns} disabled={columns > columnCapacity} className="bg-white dark:bg-base-100 text-gray-900 dark:text-base-content">
                    {t('accounts.layout.column_count', { count: columns })}
                  </option>
                ))}
              </select>
            </div>
          )}

          <AddAccountDialog onAdd={handleAddAccount} showText={false} />

          <button
            data-testid="open-quota-meter-btn"
            className="h-[34px] px-3 bg-sky-50 dark:bg-sky-950/40 text-sky-700 dark:text-sky-300 border border-sky-200/70 dark:border-sky-800/50 text-xs font-medium rounded-lg hover:bg-sky-100 dark:hover:bg-sky-900/50 transition-colors flex items-center gap-1.5 shadow-xs whitespace-nowrap shrink-0"
            onClick={() => {
              setCycleModalAccountId(currentAccount?.id || accounts[0]?.id);
              setCycleModalTab('meter');
              setIsCycleModalOpen(true);
            }}
            title={t("accounts.quota_meter_title", "Quota Meter 共享池本机/他人用量拆分")}
          >
            <Gauge className="w-3.5 h-3.5" />
            <span className="hidden md:inline">
              {t("accounts.quota_meter_btn", "共享池账本")}
            </span>
          </button>

          <button
            className="h-[34px] px-3 bg-indigo-50 dark:bg-indigo-950/40 text-indigo-600 dark:text-indigo-400 border border-indigo-200/60 dark:border-indigo-800/50 text-xs font-medium rounded-lg hover:bg-indigo-100 dark:hover:bg-indigo-900/50 transition-colors flex items-center gap-1.5 shadow-xs whitespace-nowrap shrink-0"
            onClick={() => {
              setCycleModalAccountId(undefined);
              setCycleModalTab('cycles');
              setIsCycleModalOpen(true);
            }}
            title={t("accounts.cycle_history_title", "周期额度变化与消耗统计")}
          >
            <Activity className="w-3.5 h-3.5" />
            <span className="hidden md:inline">
              {t("accounts.cycle_history_btn", "周期变化")}
            </span>
          </button>

          {selectedIds.size > 0 && (
            <>
              <button
                className="h-[34px] px-2.5 bg-amber-500 text-white text-xs font-medium rounded-lg hover:bg-amber-600 transition-colors flex items-center gap-1.5 shadow-sm whitespace-nowrap shrink-0"
                onClick={() => handleBatchSetDisabled(true)}
                title={t("accounts.disable_selected", {
                  count: selectedIds.size,
                })}
              >
                <Ban className="w-3.5 h-3.5" />
                <span className="hidden xl:inline">
                  {t("accounts.disable_selected", { count: selectedIds.size })}
                </span>
              </button>
              <button
                className="h-[34px] px-2.5 bg-emerald-600 text-white text-xs font-medium rounded-lg hover:bg-emerald-700 transition-colors flex items-center gap-1.5 shadow-sm whitespace-nowrap shrink-0"
                onClick={() => handleBatchSetDisabled(false)}
                title={t("accounts.enable_selected", {
                  count: selectedIds.size,
                })}
              >
                <CheckCircle2 className="w-3.5 h-3.5" />
                <span className="hidden xl:inline">
                  {t("accounts.enable_selected", { count: selectedIds.size })}
                </span>
              </button>
              <button
                className="h-[34px] px-2.5 bg-red-500 text-white text-xs font-medium rounded-lg hover:bg-red-600 transition-colors flex items-center gap-1.5 shadow-sm whitespace-nowrap shrink-0"
                onClick={handleBatchDelete}
                title={t("accounts.delete_selected", {
                  count: selectedIds.size,
                })}
              >
                <Trash2 className="w-3.5 h-3.5" />
                <span className="hidden xl:inline">
                  {t("accounts.delete_selected", { count: selectedIds.size })}
                </span>
              </button>
            </>
          )}

          <button
            className={`h-[34px] px-3 bg-blue-500 text-white text-xs font-medium rounded-lg hover:bg-blue-600 transition-colors flex items-center gap-1.5 shadow-sm whitespace-nowrap shrink-0 ${isRefreshing ? "opacity-70 cursor-not-allowed" : ""}`}
            onClick={handleRefreshClick}
            disabled={isRefreshing}
            title={
              selectedIds.size > 0
                ? t("accounts.refresh_selected", { count: selectedIds.size })
                : t("accounts.refresh_all")
            }
          >
            <RefreshCw
              className={`w-3.5 h-3.5 ${isRefreshing ? "animate-spin" : ""}`}
            />
            <span className="hidden sm:inline">
              {isRefreshing
                ? t("common.loading")
                : selectedIds.size > 0
                  ? t("accounts.refresh_selected", { count: selectedIds.size })
                  : t("accounts.refresh_all")}
            </span>
          </button>

          {selectedIds.size > 0 && (
            <button
              className="h-[34px] px-2.5 bg-emerald-500 text-white text-xs font-medium rounded-lg hover:bg-emerald-600 transition-colors flex items-center gap-1.5 shadow-sm whitespace-nowrap shrink-0"
              onClick={() => handleExport([...selectedIds])}
              aria-label={t('accounts.export_selected', { count: selectedIds.size })}
              title={t('accounts.export_selected', { count: selectedIds.size })}
            >
              <Download className="w-3.5 h-3.5" />
            </button>
          )}
        </div>
      </div>

      {/* 第二行：搜索、配额窗口、等级过滤与视图控制（统一 34px 高度） */}
      <div className="flex-none flex flex-wrap items-center gap-2">
        {/* 搜索框 - 响应式:大屏显示输入框,小屏显示图标 */}
        <div className="hidden lg:block flex-none w-48 relative">
          <Search className="absolute left-3 top-1/2 transform -translate-y-1/2 w-3.5 h-3.5 text-gray-400" />
          <input
            type="text"
            placeholder={t('accounts.search_placeholder')}
            className="w-full h-[34px] pl-8 pr-3 bg-white dark:bg-base-100 text-xs text-gray-900 dark:text-base-content border border-gray-200/90 dark:border-base-300 rounded-lg focus:outline-none focus:ring-2 focus:ring-blue-500 focus:border-transparent placeholder:text-gray-400 dark:placeholder:text-gray-500"
            value={searchQuery}
            onChange={(e) => setSearchQuery(e.target.value)}
          />
        </div>

        {/* 搜索按钮 - 小屏显示 */}
        <div className="lg:hidden relative">
          {!isSearchExpanded ? (
            <button
              onClick={() => {
                setIsSearchExpanded(true);
                setTimeout(() => searchInputRef.current?.focus(), 100);
              }}
              className="h-[34px] w-[34px] grid place-items-center bg-gray-100 dark:bg-base-200 hover:bg-gray-200 dark:hover:bg-base-100 rounded-lg transition-colors"
              title={t('accounts.search_placeholder')}
            >
              <Search className="w-4 h-4 text-gray-600 dark:text-gray-300" />
            </button>
          ) : (
            <div className="absolute left-0 top-0 z-10 w-64 flex items-center gap-1">
              <div className="flex-1 relative">
                <Search className="absolute left-3 top-1/2 transform -translate-y-1/2 w-3.5 h-3.5 text-gray-400" />
                <input
                  ref={searchInputRef}
                  type="text"
                  placeholder={t('accounts.search_placeholder')}
                  className="w-full h-[34px] pl-8 pr-3 bg-white dark:bg-base-100 text-xs text-gray-900 dark:text-base-content border border-gray-200 dark:border-base-300 rounded-lg focus:outline-none focus:ring-2 focus:ring-blue-500 focus:border-transparent placeholder:text-gray-400 dark:placeholder:text-gray-500 shadow-lg"
                  value={searchQuery}
                  onChange={(e) => setSearchQuery(e.target.value)}
                  onBlur={() => setIsSearchExpanded(false)}
                />
              </div>
            </div>
          )}
        </div>

        {/* 配额周期切换 (全部 / 5H / 7天周配额) */}
        <div className="h-[34px] flex gap-0.5 bg-gray-100 dark:bg-base-200 p-1 rounded-lg shrink-0 items-center">
          <button className={cn('h-[26px] px-2.5 text-xs font-semibold rounded-md transition-all flex items-center', quotaWindow === 'all' ? 'bg-white dark:bg-base-100 text-blue-600 dark:text-blue-400 shadow-sm' : 'text-gray-500 dark:text-gray-400 hover:text-gray-900 dark:hover:text-base-content')}
            onClick={() => setQuotaWindow('all')} title={t('accounts.layout.all_windows')}>{t('accounts.all')}</button>
          <button
            className={cn(
              "h-[26px] px-2.5 text-xs font-semibold rounded-md transition-all flex items-center gap-1",
              quotaWindow === "5h"
                ? "bg-white dark:bg-base-100 text-blue-600 dark:text-blue-400 shadow-sm"
                : "text-gray-500 dark:text-gray-400 hover:text-gray-900 dark:hover:text-base-content",
            )}
            onClick={() => setQuotaWindow("5h")}
            title={t("accounts.quota_window_5h", "5小时滑动配额")}
          >
            <Clock className="w-3.5 h-3.5" />
            <span>5H</span>
          </button>
          <button
            className={cn(
              "h-[26px] px-2.5 text-xs font-semibold rounded-md transition-all flex items-center gap-1",
              quotaWindow === "weekly"
                ? "bg-white dark:bg-base-100 text-blue-600 dark:text-blue-400 shadow-sm"
                : "text-gray-500 dark:text-gray-400 hover:text-gray-900 dark:hover:text-base-content",
            )}
            onClick={() => setQuotaWindow("weekly")}
            title={t("accounts.quota_window_weekly", "7天周配额")}
          >
            <Calendar className="w-3.5 h-3.5" />
            <span>{t("accounts.quota_window_weekly_short", "周配额")}</span>
          </button>
        </div>

        {/* 过滤按钮组 - 统一分段胶囊 */}
        <div className="h-[34px] flex items-center gap-0.5 bg-gray-100 dark:bg-base-200 p-1 rounded-lg shrink-0">
          {/* 全部 */}
          <button
            className={cn(
              "h-[26px] px-2 md:px-2.5 rounded-md text-[11px] font-semibold transition-all flex items-center gap-1.5 whitespace-nowrap shrink-0",
              filter === 'all'
                ? "bg-white dark:bg-base-100 text-blue-600 dark:text-blue-400 shadow-sm"
                : "text-gray-500 dark:text-gray-400 hover:text-gray-900 dark:hover:text-base-content"
            )}
            onClick={() => setFilter('all')}
            title={`${t('accounts.all')} (${filterCounts.all})`}
          >
            <span className="hidden md:inline">{t('accounts.all')}</span>
            <span className={cn(
              "px-1.5 py-0.5 rounded text-[10px] font-bold leading-none transition-colors",
              filter === 'all'
                ? "bg-blue-100 dark:bg-blue-500/20 text-blue-600 dark:text-blue-400"
                : "bg-gray-200/90 dark:bg-gray-700 text-gray-500 dark:text-gray-400"
            )}>
              {filterCounts.all}
            </span>
          </button>

          {/* PRO */}
          <button
            className={cn(
              "h-[26px] px-2 md:px-2.5 rounded-md text-[11px] font-semibold transition-all flex items-center gap-1.5 whitespace-nowrap shrink-0",
              filter === 'pro'
                ? "bg-white dark:bg-base-100 text-blue-600 dark:text-blue-400 shadow-sm"
                : "text-gray-500 dark:text-gray-400 hover:text-gray-900 dark:hover:text-base-content"
            )}
            onClick={() => setFilter('pro')}
            title={`${t('accounts.pro')} (${filterCounts.pro})`}
          >
            <span className="hidden md:inline">{t('accounts.pro')}</span>
            <span className={cn(
              "px-1.5 py-0.5 rounded text-[10px] font-bold leading-none transition-colors",
              filter === 'pro'
                ? "bg-blue-100 dark:bg-blue-500/20 text-blue-600 dark:text-blue-400"
                : "bg-gray-200/90 dark:bg-gray-700 text-gray-500 dark:text-gray-400"
            )}>
              {filterCounts.pro}
            </span>
          </button>

          {/* ULTRA */}
          <button
            className={cn(
              "h-[26px] flex px-2 lg:px-2.5 rounded-md text-[11px] font-semibold transition-all items-center gap-1.5 whitespace-nowrap shrink-0",
              filter === 'ultra'
                ? "bg-white dark:bg-base-100 text-blue-600 dark:text-blue-400 shadow-sm"
                : "text-gray-500 dark:text-gray-400 hover:text-gray-900 dark:hover:text-base-content"
            )}
            onClick={() => setFilter('ultra')}
            title={`${t('accounts.ultra')} (${filterCounts.ultra})`}
          >
            <span className="hidden md:inline">{t('accounts.ultra')}</span>
            <span className={cn(
              "px-1.5 py-0.5 rounded text-[10px] font-bold leading-none transition-colors",
              filter === 'ultra'
                ? "bg-blue-100 dark:bg-blue-500/20 text-blue-600 dark:text-blue-400"
                : "bg-gray-200/90 dark:bg-gray-700 text-gray-500 dark:text-gray-400"
            )}>
              {filterCounts.ultra}
            </span>
          </button>

          {/* FREE */}
          <button
            className={cn(
              "h-[26px] flex px-2 lg:px-2.5 rounded-md text-[11px] font-semibold transition-all items-center gap-1.5 whitespace-nowrap shrink-0",
              filter === 'free'
                ? "bg-white dark:bg-base-100 text-blue-600 dark:text-blue-400 shadow-sm"
                : "text-gray-500 dark:text-gray-400 hover:text-gray-900 dark:hover:text-base-content"
            )}
            onClick={() => setFilter('free')}
            title={`${t('accounts.free')} (${filterCounts.free})`}
          >
            <span className="hidden md:inline">{t('accounts.free')}</span>
            <span className={cn(
              "px-1.5 py-0.5 rounded text-[10px] font-bold leading-none transition-colors",
              filter === 'free'
                ? "bg-blue-100 dark:bg-blue-500/20 text-blue-600 dark:text-blue-400"
                : "bg-gray-200/90 dark:bg-gray-700 text-gray-500 dark:text-gray-400"
            )}>
              {filterCounts.free}
            </span>
          </button>
          {(filterCounts.unknown > 0 || filter === 'unknown') && (
            <button
              className={cn(
                "h-[26px] px-2 md:px-2.5 rounded-md text-[11px] font-semibold transition-all flex items-center gap-1.5 whitespace-nowrap shrink-0",
                filter === 'unknown'
                  ? "bg-white dark:bg-base-100 text-blue-600 dark:text-blue-400 shadow-sm"
                  : "text-gray-500 dark:text-gray-400 hover:text-gray-900 dark:hover:text-base-content"
              )}
              onClick={() => setFilter('unknown')}
              title={`${t('accounts.unknown')} (${filterCounts.unknown})`}
            >
              <span className="hidden md:inline">{t('accounts.unknown')}</span>
              <span className={cn(
                "px-1.5 py-0.5 rounded text-[10px] font-bold leading-none transition-colors",
                filter === 'unknown'
                  ? "bg-blue-100 dark:bg-blue-500/20 text-blue-600 dark:text-blue-400"
                  : "bg-gray-200/90 dark:bg-gray-700 text-gray-500 dark:text-gray-400"
              )}>
                {filterCounts.unknown}
              </span>
            </button>
          )}
        </div>

        <div className="flex-1 min-w-[8px]"></div>

        {/* 视图切换 + 隐私模式 + 全选 */}
        <div className="flex items-center gap-2.5 shrink-0">
          <div className="h-[34px] flex items-center gap-0.5 bg-gray-100 dark:bg-base-200 p-1 rounded-lg shrink-0">
            <button className={cn('h-[26px] w-[28px] grid place-items-center rounded-md transition-all', viewMode === 'compact' ? 'bg-white dark:bg-base-100 text-blue-600 dark:text-blue-400 shadow-sm' : 'text-gray-500 dark:text-gray-400 hover:text-gray-900 dark:hover:text-base-content')}
              onClick={() => setViewMode('compact')} aria-pressed={viewMode === 'compact'} title={t('accounts.views.compact')} aria-label={t('accounts.views.compact')}><Rows3 className="w-4 h-4" /></button>
            <button
              className={cn(
                "h-[26px] w-[28px] grid place-items-center rounded-md transition-all",
                viewMode === "list"
                  ? "bg-white dark:bg-base-100 text-blue-600 dark:text-blue-400 shadow-sm"
                  : "text-gray-500 dark:text-gray-400 hover:text-gray-900 dark:hover:text-base-content",
              )}
              onClick={() => setViewMode("list")}
              aria-pressed={viewMode === 'list'}
              title={t("accounts.views.list")}
            >
              <List className="w-4 h-4" />
            </button>
            <button
              className={cn(
                "h-[26px] w-[28px] grid place-items-center rounded-md transition-all",
                viewMode === "grid"
                  ? "bg-white dark:bg-base-100 text-blue-600 dark:text-blue-400 shadow-sm"
                  : "text-gray-500 dark:text-gray-400 hover:text-gray-900 dark:hover:text-base-content",
              )}
              onClick={() => setViewMode("grid")}
              aria-pressed={viewMode === 'grid'}
              title={t("accounts.views.grid")}
            >
              <LayoutGrid className="w-4 h-4" />
            </button>
            <button
              type="button"
              data-testid="toggle-privacy-mode"
              className={cn(
                "h-[26px] w-[28px] grid place-items-center rounded-md transition-all",
                privacyMode
                  ? "bg-white dark:bg-base-100 text-blue-600 dark:text-blue-400 shadow-sm"
                  : "text-gray-500 dark:text-gray-400 hover:text-gray-900 dark:hover:text-base-content",
              )}
              onClick={togglePrivacyMode}
              aria-pressed={privacyMode}
              title={t(privacyMode ? "accounts.layout.show_emails" : "accounts.layout.hide_emails")}
              aria-label={t(privacyMode ? "accounts.layout.show_emails" : "accounts.layout.hide_emails")}
            >
              {privacyMode ? <EyeOff className="w-4 h-4" /> : <Eye className="w-4 h-4" />}
            </button>
          </div>

          {viewMode !== 'list' && <div className="h-[34px] flex items-center gap-1.5 text-xs text-gray-500 dark:text-gray-400">
            <AccountSelection checked={paginatedAccounts.length > 0 && paginatedAccounts.every(account => selectedIds.has(account.id))}
              indeterminate={paginatedAccounts.some(account => selectedIds.has(account.id)) && !paginatedAccounts.every(account => selectedIds.has(account.id))}
              label={t('accounts.select_page')} onChange={handleToggleAll} />{t('accounts.select_all')}
          </div>}
        </div>
      </div>

      <ArgonPoolSummary snapshot={accountData.snapshot} now={accountData.now} staleMinutes={config?.refresh_interval} valuationsMap={valuationsMap} />

      {/* 账号列表内容区域 */}
      <div className="flex-1 min-h-0 relative" ref={containerRef}>
        {viewMode === "list" ? (
          <div className="h-full bg-white dark:bg-base-100 rounded-2xl shadow-sm border border-gray-100 dark:border-base-200 flex flex-col overflow-hidden">
            <div className="flex-1 overflow-y-auto">
              <AccountTable
                accounts={paginatedAccounts}
                selectedIds={selectedIds}
                refreshingIds={refreshingIds}
                onToggleSelect={handleToggleSelect}
                onToggleAll={handleToggleAll}
                currentAccountId={currentAccount?.id || null}
                switchingAccountId={switchingAccountId}
                onSwitch={handleSwitch}
                onRefresh={handleRefresh}
                onEditLabel={handleEditLabel}
                onDelete={handleDelete}
                onExport={id => handleExport([id])}
                onToggleDisabled={handleToggleDisabled}
                onViewCycleHistory={id => {
                  setCycleModalAccountId(id);
                  setCycleModalTab('meter');
                  setIsCycleModalOpen(true);
                }}
                onReorder={reorderAccounts}
                quotaWindow={quotaWindow}
                valuationsMap={valuationsMap}
              />
            </div>
          </div>
        ) : (
          <div className={`h-full ${viewMode === 'grid' ? 'account-screen-grid' : 'overflow-y-auto'}`} data-account-scroller>
            <AccountGrid
              accounts={paginatedAccounts}
              selectedIds={selectedIds}
              refreshingIds={refreshingIds}
              onToggleSelect={handleToggleSelect}
              currentAccountId={currentAccount?.id || null}
              switchingAccountId={switchingAccountId}
              onSwitch={handleSwitch}
              onRefresh={handleRefresh}
              onEditLabel={handleEditLabel}
              onDelete={handleDelete}
              onExport={id => handleExport([id])}
              onToggleDisabled={handleToggleDisabled}
              onViewCycleHistory={id => {
                setCycleModalAccountId(id);
                setCycleModalTab('meter');
                setIsCycleModalOpen(true);
              }}
              onReorder={reorderAccounts}
              quotaWindow={quotaWindow}
              compact={viewMode === 'compact'} columns={responsiveColumns} statusById={statusById} reserve={reserve}
              valuationsMap={valuationsMap}
            />
          </div>
        )}
      </div>

      {/* 极简分页 - 无边框浮动样式 */}
      {filteredAccounts.length > 0 && (
        <div className="flex-none">
          <Pagination
            currentPage={currentPage}
            totalPages={Math.ceil(filteredAccounts.length / ITEMS_PER_PAGE)}
            onPageChange={handlePageChange}
            totalItems={filteredAccounts.length}
            itemsPerPage={ITEMS_PER_PAGE}
            alwaysShow={viewMode === 'grid'}
            onPageSizeChange={viewMode === 'grid' ? undefined : (newSize) => {
              setLocalPageSize(newSize);
              setCurrentPage(1); // 重置到第一页
            }}
            pageSizeOptions={[10, 20, 50, 100]}
          />
        </div>
      )}

      <ModalDialog
        isOpen={isBatchDelete}
        title={t("accounts.dialog.batch_delete_title")}
        message={t("accounts.dialog.batch_delete_msg", { count: selectedIds.size })}
        type="confirm"
        confirmText={t("common.delete")}
        isDestructive={true}
        onConfirm={executeBatchDelete}
        onCancel={() => setIsBatchDelete(false)}
      />

      <ModalDialog
        isOpen={accountToDelete !== null}
        title={t("accounts.dialog.delete_title")}
        message={accountToDelete
          ? `${t("accounts.dialog.delete_msg")}\n\n${maskEmail(accountToDelete.email, privacyMode)}`
          : undefined}
        type="confirm"
        confirmText={t("common.delete")}
        isDestructive={true}
        onConfirm={executeDelete}
        onCancel={() => setAccountToDelete(null)}
      />

      <ModalDialog
        isOpen={isRefreshConfirmOpen}
        title={
          selectedIds.size > 0
            ? t("accounts.dialog.batch_refresh_title")
            : t("accounts.dialog.refresh_title")
        }
        message={
          selectedIds.size > 0
            ? t("accounts.dialog.batch_refresh_msg", {
              count: selectedIds.size,
            })
            : t("accounts.dialog.refresh_msg")
        }
        type="confirm"
        confirmText={t("common.refresh")}
        isDestructive={false}
        onConfirm={executeRefresh}
        onCancel={() => setIsRefreshConfirmOpen(false)}
      />

      <ModalDialog
        isOpen={accountToEditLabel !== null}
        title={t('accounts.edit_remark', '编辑备注')}
        type="confirm"
        confirmText={isSavingLabel ? t('common.loading') : t('common.save')}
        onConfirm={executeUpdateLabel}
        onCancel={cancelEditLabel}
      >
        <div className="space-y-2">
          <label className="text-sm font-medium text-gray-700 dark:text-gray-300">
            {t('accounts.remark', '备注')}
          </label>
          <input
            autoFocus
            type="text"
            maxLength={15}
            value={labelDraft}
            onChange={(event) => setLabelDraft(event.target.value)}
            onKeyDown={(event) => {
              if (event.key === 'Enter') {
                event.preventDefault();
                void executeUpdateLabel();
              }
            }}
            placeholder={t('accounts.remark_placeholder', '输入备注（最多15个字符）')}
            className="w-full px-3 py-2.5 bg-white dark:bg-base-200 text-gray-900 dark:text-base-content border border-gray-200 dark:border-base-300 rounded-xl focus:outline-none focus:ring-2 focus:ring-blue-500"
          />
          <div className="text-right text-xs text-gray-400 dark:text-gray-500">
            {Array.from(labelDraft).length}/15
          </div>
          <div className="border-t border-gray-100 pt-3 dark:border-base-300">
            <button type="button" onClick={() => void handleRefreshProfile()} disabled={isRefreshingProfile || isSavingLabel}
              className="flex w-full items-center justify-center gap-2 rounded-lg border border-gray-200 bg-gray-50 px-3 py-2 text-xs text-gray-700 hover:bg-gray-100 disabled:opacity-50 dark:border-base-300 dark:bg-base-200 dark:text-base-content">
              <RefreshCw size={13} className={isRefreshingProfile ? 'animate-spin' : ''} />
              {t(isRefreshingProfile ? 'accounts.profile_refresh.refreshing' : 'accounts.profile_refresh.button')}
            </button>
            <p className="mt-2 text-[11px] leading-relaxed text-gray-500">{t('accounts.profile_refresh.hint')}</p>
          </div>
        </div>
      </ModalDialog>

      <QuotaCycleModal
        isOpen={isCycleModalOpen}
        onClose={() => setIsCycleModalOpen(false)}
        initialAccountId={cycleModalAccountId}
        initialTab={cycleModalTab}
      />

    </div>
  );
}

export default Accounts;
