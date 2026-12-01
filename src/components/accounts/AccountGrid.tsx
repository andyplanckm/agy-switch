import { useState, useMemo } from 'react';
import { useTranslation } from 'react-i18next';
import {
    DndContext,
    closestCenter,
    KeyboardSensor,
    PointerSensor,
    useSensor,
    useSensors,
    DragEndEvent,
    DragStartEvent,
    DragOverlay,
} from '@dnd-kit/core';
import {
    arrayMove,
    SortableContext,
    sortableKeyboardCoordinates,
    useSortable,
    rectSortingStrategy,
} from '@dnd-kit/sortable';
import { CSS } from '@dnd-kit/utilities';
import { Account } from '../../types/account';
import AccountCard from './AccountCard';
import type { AccountQuotaWindow } from './AccountQuotaBlocks';
import type { AccountReadiness } from '../../utils/dashboardOverview';
import type { BucketValuation } from '../../utils/quotaValuation';

interface AccountGridProps {
    accounts: Account[];
    selectedIds: Set<string>;
    refreshingIds: Set<string>;
    onToggleSelect: (id: string) => void;
    currentAccountId: string | null;
    switchingAccountId: string | null;
    onSwitch: (accountId: string, targetIde?: string) => void;
    onRefresh: (accountId: string) => void;
    onEditLabel: (accountId: string) => void;
    onDelete: (accountId: string) => void;
    onExport?: (accountId: string) => void;
    onToggleDisabled?: (accountId: string) => void;
    onViewCycleHistory?: (accountId: string) => void;
    onReorder?: (accountIds: string[]) => void;
    quotaWindow?: AccountQuotaWindow;
    columns?: number;
    compact?: boolean;
    statusById?: Map<string, AccountReadiness>;
    reserve?: number;
    valuationsMap?: Record<string, BucketValuation[]>;
}

interface SortableAccountCardProps {
    account: Account;
    selected: boolean;
    isRefreshing: boolean;
    isCurrent: boolean;
    isSwitching: boolean;
    onSelect: () => void;
    onSwitch: (targetIde?: string) => void;
    onRefresh: () => void;
    onEditLabel: () => void;
    onDelete: () => void;
    onExport?: () => void;
    onToggleDisabled?: () => void;
    onViewCycleHistory?: () => void;
    quotaWindow?: AccountQuotaWindow;
    compact?: boolean;
    readiness?: AccountReadiness;
    reserve?: number;
    valuations?: BucketValuation[];
}

function SortableAccountCard({
    account,
    selected,
    isRefreshing,
    isCurrent,
    isSwitching,
    onSelect,
    onSwitch,
    onRefresh,
    onEditLabel,
    onDelete,
    onExport,
    onToggleDisabled,
    onViewCycleHistory,
    quotaWindow,
    compact, readiness, reserve, valuations,
}: SortableAccountCardProps) {
    const {
        attributes,
        listeners,
        setNodeRef,
        transform,
        transition,
        isDragging,
    } = useSortable({ id: account.id });

    const style = {
        transform: CSS.Transform.toString(transform),
        transition,
        opacity: isDragging ? 0.35 : 1,
        zIndex: isDragging ? 50 : 'auto',
    };

    return (
        <div ref={setNodeRef} style={style as React.CSSProperties} className="h-full flex flex-col">
            <AccountCard
                account={account}
                selected={selected}
                isRefreshing={isRefreshing}
                isCurrent={isCurrent}
                isSwitching={isSwitching}
                onSelect={onSelect}
                onSwitch={onSwitch}
                onRefresh={onRefresh}
                onEditLabel={onEditLabel}
                onDelete={onDelete}
                onExport={onExport}
                onToggleDisabled={onToggleDisabled}
                onViewCycleHistory={onViewCycleHistory}
                quotaWindow={quotaWindow}
                compact={compact} readiness={readiness} reserve={reserve} valuations={valuations}
                dragHandleProps={{ attributes, listeners }}
                isDragging={isDragging}
            />
        </div>
    );
}

function AccountGrid({
    accounts,
    selectedIds,
    refreshingIds,
    onToggleSelect,
    currentAccountId,
    switchingAccountId,
    onSwitch,
    onRefresh,
    onEditLabel,
    onDelete,
    onExport,
    onToggleDisabled,
    onViewCycleHistory,
    onReorder,
    quotaWindow,
    columns = 4, compact = false, statusById, reserve, valuationsMap,
}: AccountGridProps) {
    const { t } = useTranslation();
    const [activeId, setActiveId] = useState<string | null>(null);

    const sensors = useSensors(
        useSensor(PointerSensor, {
            activationConstraint: { distance: 8 },
        }),
        useSensor(KeyboardSensor, {
            coordinateGetter: sortableKeyboardCoordinates,
        })
    );

    const accountIds = useMemo(() => accounts.map(a => a.id), [accounts]);
    const activeAccount = useMemo(() => accounts.find(a => a.id === activeId), [accounts, activeId]);

    const handleDragStart = (event: DragStartEvent) => {
        setActiveId(event.active.id as string);
    };

    const handleDragEnd = (event: DragEndEvent) => {
        const { active, over } = event;
        setActiveId(null);

        if (over && active.id !== over.id) {
            const oldIndex = accountIds.indexOf(active.id as string);
            const newIndex = accountIds.indexOf(over.id as string);

            if (oldIndex !== -1 && newIndex !== -1 && onReorder) {
                onReorder(arrayMove(accountIds, oldIndex, newIndex));
            }
        }
    };

    if (accounts.length === 0) {
        return (
            <div className="bg-white dark:bg-base-100 rounded-2xl p-12 shadow-sm border border-gray-100 dark:border-base-200 text-center">
                <p className="text-gray-400 mb-2">{t('accounts.empty.title')}</p>
                <p className="text-sm text-gray-400">{t('accounts.empty.desc')}</p>
            </div>
        );
    }

    return (
        <DndContext
            sensors={sensors}
            collisionDetection={closestCenter}
            onDragStart={handleDragStart}
            onDragEnd={handleDragEnd}
        >
            <SortableContext items={accountIds} strategy={rectSortingStrategy}>
                <div data-account-grid data-view={compact ? 'compact' : 'grid'} className={`accounts-grid-layout ${compact ? 'is-compact' : ''}`} style={{ '--account-columns': columns } as React.CSSProperties}>
                    {accounts.map((account) => (
                        <SortableAccountCard
                            key={account.id}
                            account={account}
                            selected={selectedIds.has(account.id)}
                            isRefreshing={refreshingIds.has(account.id)}
                            isCurrent={account.id === currentAccountId}
                            isSwitching={account.id === switchingAccountId}
                            onSelect={() => onToggleSelect(account.id)}
                            onSwitch={(targetIde?: string) => onSwitch(account.id, targetIde)}
                            onRefresh={() => onRefresh(account.id)}
                            onEditLabel={() => onEditLabel(account.id)}
                            onDelete={() => onDelete(account.id)}
                            onExport={() => onExport?.(account.id)}
                            onToggleDisabled={() => onToggleDisabled?.(account.id)}
                            onViewCycleHistory={() => onViewCycleHistory?.(account.id)}
                            quotaWindow={quotaWindow}
                            compact={compact} readiness={statusById?.get(account.id)} reserve={reserve}
                            valuations={valuationsMap?.[account.id]}
                        />
                    ))}
                </div>
            </SortableContext>

            {/* 拖拽悬浮预览 */}
            <DragOverlay>
                {activeAccount ? (
                    <div className="w-[320px] shadow-2xl rounded-xl opacity-90 rotate-1 pointer-events-none">
                        <AccountCard
                            account={activeAccount}
                            selected={selectedIds.has(activeAccount.id)}
                            isRefreshing={refreshingIds.has(activeAccount.id)}
                            isCurrent={activeAccount.id === currentAccountId}
                            isSwitching={activeAccount.id === switchingAccountId}
                            onSelect={() => {}}
                            onSwitch={() => {}}
                            onRefresh={() => {}}
                            onEditLabel={() => {}}
                            onDelete={() => {}}
                            quotaWindow={quotaWindow}
                            readiness={statusById?.get(activeAccount.id)} reserve={reserve}
                            valuations={valuationsMap?.[activeAccount.id]}
                        />
                    </div>
                ) : null}
            </DragOverlay>
        </DndContext>
    );
}

export default AccountGrid;
