import { useId } from 'react';
import type { BulkKeyPreview, ProviderKeyStatus, ProviderKeyView } from '../../api';
import { Badge, Button, Modal, Select } from '../../components/ui';

export function KeyPoolModals({
  providerId,
  busy,
  importOpen,
  onCloseImport,
  importInput,
  setImportInput,
  importPrio,
  setImportPrio,
  importWeight,
  setImportWeight,
  importRpm,
  setImportRpm,
  importTpm,
  setImportTpm,
  importQuotaUsd,
  setImportQuotaUsd,
  preview,
  onResetPreview,
  onPreviewKeys,
  onImportKeys,
  editKeyTarget,
  setEditKeyTarget,
  onSaveKeyPatch,
  disableModalOpen,
  onCloseDisableModal,
  disableReason,
  setDisableReason,
  selectedCount,
  onConfirmDisable,
}: {
  providerId: string;
  busy: boolean;
  importOpen: boolean;
  onCloseImport: () => void;
  importInput: string;
  setImportInput: (v: string) => void;
  importPrio: number;
  setImportPrio: (v: number) => void;
  importWeight: number;
  setImportWeight: (v: number) => void;
  importRpm: number;
  setImportRpm: (v: number) => void;
  importTpm: number;
  setImportTpm: (v: number) => void;
  importQuotaUsd: string;
  setImportQuotaUsd: (v: string) => void;
  preview: BulkKeyPreview | null;
  onResetPreview: () => void;
  onPreviewKeys: () => void;
  onImportKeys: () => void;
  editKeyTarget: ProviderKeyView | null;
  setEditKeyTarget: (k: ProviderKeyView | null) => void;
  onSaveKeyPatch: () => void;
  disableModalOpen: boolean;
  onCloseDisableModal: () => void;
  disableReason: string;
  setDisableReason: (v: string) => void;
  selectedCount: number;
  onConfirmDisable: () => void;
}) {
  const uid = useId();

  return (
    <>
      <Modal
        open={importOpen}
        title={`Bulk Import Keys (${providerId})`}
        onClose={onCloseImport}
        maxWidth="max-w-2xl"
      >
        <div className="flex flex-col gap-3">
          <div>
            <label
              htmlFor={`${uid}-imp-input`}
              className="block text-xs text-[var(--ink-secondary)] mb-1"
            >
              One key per line (sk-... or label,sk-...)
            </label>
            <textarea
              id={`${uid}-imp-input`}
              rows={5}
              className="gk-input mono"
              placeholder={'primary-key,sk-proj-xxxx\nbackup-key,sk-proj-yyyy'}
              value={importInput}
              onChange={(e) => {
                setImportInput(e.target.value);
                onResetPreview();
              }}
            />
          </div>

          <div className="grid grid-cols-2 sm:grid-cols-5 gap-2.5">
            <div>
              <label
                htmlFor={`${uid}-imp-prio`}
                className="block text-[11px] text-[var(--ink-secondary)] mb-1"
              >
                Priority
              </label>
              <input
                id={`${uid}-imp-prio`}
                type="number"
                className="gk-input mono"
                value={importPrio}
                onChange={(e) => setImportPrio(Number(e.target.value) || 0)}
              />
            </div>
            <div>
              <label
                htmlFor={`${uid}-imp-weight`}
                className="block text-[11px] text-[var(--ink-secondary)] mb-1"
              >
                Weight
              </label>
              <input
                id={`${uid}-imp-weight`}
                type="number"
                min={1}
                className="gk-input mono"
                value={importWeight}
                onChange={(e) => setImportWeight(Number(e.target.value) || 1)}
              />
            </div>
            <div>
              <label
                htmlFor={`${uid}-imp-rpm`}
                className="block text-[11px] text-[var(--ink-secondary)] mb-1"
              >
                RPM Limit
              </label>
              <input
                id={`${uid}-imp-rpm`}
                type="number"
                min={0}
                className="gk-input mono"
                value={importRpm}
                onChange={(e) => setImportRpm(Number(e.target.value) || 0)}
              />
            </div>
            <div>
              <label
                htmlFor={`${uid}-imp-tpm`}
                className="block text-[11px] text-[var(--ink-secondary)] mb-1"
              >
                TPM Limit
              </label>
              <input
                id={`${uid}-imp-tpm`}
                type="number"
                min={0}
                className="gk-input mono"
                value={importTpm}
                onChange={(e) => setImportTpm(Number(e.target.value) || 0)}
              />
            </div>
            <div>
              <label
                htmlFor={`${uid}-imp-quota`}
                className="block text-[11px] text-[var(--ink-secondary)] mb-1"
              >
                Quota USD
              </label>
              <input
                id={`${uid}-imp-quota`}
                type="number"
                step="0.01"
                min={0}
                className="gk-input mono"
                placeholder="unlimited"
                value={importQuotaUsd}
                onChange={(e) => setImportQuotaUsd(e.target.value)}
              />
            </div>
          </div>

          {preview && (
            <div className="gk-recessed p-3 flex flex-col gap-2">
              <div className="flex items-center gap-2 flex-wrap">
                <Badge tone="ok">{preview.valid.length} valid</Badge>
                <Badge tone="neu">{preview.existing_count} existing</Badge>
                <Badge tone={preview.duplicate_lines.length > 0 ? 'warn' : 'neu'}>
                  {preview.duplicate_lines.length} duplicates
                </Badge>
                <Badge tone={preview.invalid_lines.length > 0 ? 'err' : 'neu'}>
                  {preview.invalid_lines.length} invalid
                </Badge>
              </div>
              {preview.valid.length > 0 && (
                <div className="max-h-36 overflow-y-auto text-xs mono flex flex-col gap-1 pt-1">
                  {preview.valid.slice(0, 30).map((item, idx) => (
                    <div key={idx} className="flex justify-between text-[var(--ink-secondary)]">
                      <span>{item.label}</span>
                      <span>
                        ****{item.last4} {item.already_exists ? '(skip)' : ''}
                      </span>
                    </div>
                  ))}
                </div>
              )}
            </div>
          )}

          <div className="flex justify-between items-center gap-2 mt-2 flex-wrap">
            <Button disabled={busy || !importInput.trim()} onClick={onPreviewKeys}>
              Preview Dedupe
            </Button>
            <div className="flex items-center gap-2">
              <Button onClick={onCloseImport}>Cancel</Button>
              <Button
                variant="primary"
                disabled={busy || !importInput.trim()}
                onClick={onImportKeys}
              >
                {busy ? 'Importing...' : 'Import & Encrypt'}
              </Button>
            </div>
          </div>
        </div>
      </Modal>

      <Modal
        open={Boolean(editKeyTarget)}
        title={`Edit Key: ${editKeyTarget?.label ?? ''}`}
        onClose={() => setEditKeyTarget(null)}
      >
        {editKeyTarget && (
          <div className="flex flex-col gap-3">
            <div className="grid grid-cols-2 gap-3">
              <div>
                <label
                  htmlFor={`${uid}-ek-label`}
                  className="block text-xs text-[var(--ink-secondary)] mb-1"
                >
                  Label
                </label>
                <input
                  id={`${uid}-ek-label`}
                  className="gk-input"
                  value={editKeyTarget.label}
                  onChange={(e) => setEditKeyTarget({ ...editKeyTarget, label: e.target.value })}
                />
              </div>
              <div>
                <label
                  htmlFor={`${uid}-ek-status`}
                  className="block text-xs text-[var(--ink-secondary)] mb-1"
                >
                  Status
                </label>
                <Select
                  id={`${uid}-ek-status`}
                  ariaLabel="Status"
                  value={editKeyTarget.status}
                  onChange={(val) =>
                    setEditKeyTarget({
                      ...editKeyTarget,
                      status: val as ProviderKeyStatus,
                    })
                  }
                  options={[
                    { value: 'active', label: 'active' },
                    { value: 'disabled', label: 'disabled' },
                  ]}
                />
              </div>
            </div>
            <div className="grid grid-cols-2 sm:grid-cols-4 gap-2.5">
              <div>
                <label
                  htmlFor={`${uid}-ek-prio`}
                  className="block text-xs text-[var(--ink-secondary)] mb-1"
                >
                  Priority
                </label>
                <input
                  id={`${uid}-ek-prio`}
                  type="number"
                  className="gk-input mono"
                  value={editKeyTarget.priority}
                  onChange={(e) =>
                    setEditKeyTarget({ ...editKeyTarget, priority: Number(e.target.value) || 0 })
                  }
                />
              </div>
              <div>
                <label
                  htmlFor={`${uid}-ek-weight`}
                  className="block text-xs text-[var(--ink-secondary)] mb-1"
                >
                  Weight
                </label>
                <input
                  id={`${uid}-ek-weight`}
                  type="number"
                  min={1}
                  className="gk-input mono"
                  value={editKeyTarget.weight}
                  onChange={(e) =>
                    setEditKeyTarget({ ...editKeyTarget, weight: Number(e.target.value) || 1 })
                  }
                />
              </div>
              <div>
                <label
                  htmlFor={`${uid}-ek-rpm`}
                  className="block text-xs text-[var(--ink-secondary)] mb-1"
                >
                  RPM
                </label>
                <input
                  id={`${uid}-ek-rpm`}
                  type="number"
                  min={0}
                  className="gk-input mono"
                  value={editKeyTarget.rpm_limit}
                  onChange={(e) =>
                    setEditKeyTarget({ ...editKeyTarget, rpm_limit: Number(e.target.value) || 0 })
                  }
                />
              </div>
              <div>
                <label
                  htmlFor={`${uid}-ek-tpm`}
                  className="block text-xs text-[var(--ink-secondary)] mb-1"
                >
                  TPM
                </label>
                <input
                  id={`${uid}-ek-tpm`}
                  type="number"
                  min={0}
                  className="gk-input mono"
                  value={editKeyTarget.tpm_limit}
                  onChange={(e) =>
                    setEditKeyTarget({ ...editKeyTarget, tpm_limit: Number(e.target.value) || 0 })
                  }
                />
              </div>
            </div>
            <div>
              <label
                htmlFor={`${uid}-ek-quota`}
                className="block text-xs text-[var(--ink-secondary)] mb-1"
              >
                Quota Limit USD (empty = unlimited)
              </label>
              <input
                id={`${uid}-ek-quota`}
                type="number"
                step="0.01"
                min={0}
                className="gk-input mono"
                value={editKeyTarget.quota_limit_usd ?? ''}
                onChange={(e) =>
                  setEditKeyTarget({
                    ...editKeyTarget,
                    quota_limit_usd: e.target.value ? Number(e.target.value) : null,
                  })
                }
              />
            </div>
            <div className="flex justify-end gap-2 mt-3">
              <Button onClick={() => setEditKeyTarget(null)}>Cancel</Button>
              <Button variant="primary" disabled={busy} onClick={onSaveKeyPatch}>
                Save
              </Button>
            </div>
          </div>
        )}
      </Modal>

      <Modal open={disableModalOpen} title="Disable Selected Keys" onClose={onCloseDisableModal}>
        <div>
          <label
            htmlFor={`${uid}-dis-reason`}
            className="block text-xs text-[var(--ink-secondary)] mb-1"
          >
            Disable Reason
          </label>
          <input
            id={`${uid}-dis-reason`}
            className="gk-input"
            value={disableReason}
            onChange={(e) => setDisableReason(e.target.value)}
          />
        </div>
        <div className="flex justify-end gap-2 mt-4">
          <Button onClick={onCloseDisableModal}>Cancel</Button>
          <Button variant="danger" disabled={busy} onClick={onConfirmDisable}>
            Disable {selectedCount} {selectedCount === 1 ? 'Key' : 'Keys'}
          </Button>
        </div>
      </Modal>
    </>
  );
}
