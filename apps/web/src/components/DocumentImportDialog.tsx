import { useState, type FormEvent } from "react";
import { useT, type MessageKey } from "../i18n";
import { DOC_TYPES, type DocType, type DocumentSummary, type RegisterDocumentRequest } from "../lib/types";
import { Modal, ErrorNotice } from "./ui";
import { listDocuments } from "../lib/api";
import { useAsyncAction } from "../lib/useAsyncAction";

export type ImportTarget = Pick<DocumentSummary,
  "id" | "title" | "business_domain" | "doc_type" | "current_revision_id" |
  "pending_revision_id" | "pending_source_revision">;

// Freeze the exact pair the operator saw. A retry must never fetch a fresh
// baseline and silently discard another editor's intervening upload.
export function revisionGuard(target?: ImportTarget) {
  return target ? {
    expected_current_revision_id: target.current_revision_id,
    expected_pending_revision_id: target.pending_revision_id ?? null,
  } : {};
}

export function RevisionGuard({ target, checked, disabled, onChange }: {
  target: ImportTarget; checked: boolean; disabled?: boolean; onChange: (checked: boolean) => void;
}) {
  const { t } = useT();
  if (!target.current_revision_id) return <span role="alert">{t("upload.stale")}</span>;
  return <>
    <span className="muted">{t("daily.current")} · {target.current_revision_id.slice(0, 8)} · {t("upload.revisionHint")}</span>
    {target.pending_revision_id && <label className="row row-wrap">
      <input type="checkbox" className="confirm-replace" checked={checked} disabled={disabled}
        onChange={(event) => onChange(event.target.checked)} />
      {t("upload.replacePending", { name: [target.pending_source_revision, target.pending_revision_id.slice(0, 8)]
        .filter(Boolean).join(" · ") })}
    </label>}
  </>;
}

export type ImportMetadata = Omit<RegisterDocumentRequest, "object_key" | "mime_type">;

export function DocumentImportDialog({
  file,
  projectId,
  initial,
  documents,
  onClose,
  onConfirm,
}: {
  file: File;
  projectId: string;
  initial?: ImportTarget;
  documents: DocumentSummary[];
  onClose: () => void;
  onConfirm: (metadata: ImportMetadata, targetId: string) => void;
}) {
  const { t } = useT();
  const [targetId, setTargetId] = useState(initial?.id ?? "");
  const [replacePending, setReplacePending] = useState(false);
  const [query, setQuery] = useState(initial?.title ?? "");
  const [found, setFound] = useState<ImportTarget[]>(initial ? [initial] : documents);
  const [cursor, setCursor] = useState<string | null>(null);
  const [applied, setApplied] = useState("");
  const { loading, error, run } = useAsyncAction();

  function lookup(next?: string) {
    const q = next ? applied : query.trim();
    if (!next) {
      setTargetId("");
      setReplacePending(false);
      setFound([]);
      setCursor(null);
    }
    void run(async (current) => {
      const batch = await listDocuments(projectId, { q, cursor: next });
      if (!current()) return;
      setApplied(q);
      setFound((prev) => next ? [...prev, ...batch.items] : batch.items);
      setCursor(batch.next_cursor ?? null);
    });
  }
  const [title, setTitle] = useState(file.name.replace(/\.(pdf|xlsx|xlsm|docx|pptx)$/i, ""));
  const [docType, setDocType] = useState<DocType | "">("");
  const [domain, setDomain] = useState("");
  const [source, setSource] = useState("");
  const target = found.find((doc) => doc.id === targetId);
  const valid = targetId
    ? !!target?.current_revision_id && (!target.pending_revision_id || replacePending)
    : !!title.trim() && !!docType;

  function submit(event: FormEvent) {
    event.preventDefault();
    const type = target?.doc_type ?? docType;
    if (!valid || !type) return;
    onConfirm({
      ...revisionGuard(target),
      title: target?.title ?? title.trim(),
      doc_type: type,
      business_domain: target ? target.business_domain : domain.trim() || null,
      source_revision: source.trim() || null,
    }, targetId);
  }

  return (
    <Modal title={t("documents.upload")} onClose={onClose}>
      <form className="stack" onSubmit={submit}>
        <strong>{file.name}</strong>
        <div className="row row-wrap">
          <input id="import-lookup" className="input" type="search" aria-label={t("ux.findTarget")}
            placeholder={t("ux.findTarget")} value={query}
            onChange={(event) => setQuery(event.target.value)}
            onKeyDown={(event) => {
              if (event.key === "Enter" && !event.nativeEvent.isComposing) { event.preventDefault(); lookup(); }
            }} />
          <button className="btn btn-sm" disabled={loading} type="button" onClick={() => lookup()}>{t("search.submit")}</button>
          {cursor && <button className="btn btn-sm" type="button" disabled={loading}
            onClick={() => lookup(cursor)}>{t("documents.more")}</button>}
        </div>
        {error ? <ErrorNotice error={error} /> : loading ? <div role="status">{t("common.loading")}</div>
          : applied && !found.length ? <div role="status">{t("ux.noMatch")}</div> : null}
        <label className="field">
          <span className="label">{t("upload.target")}</span>
          <select className="select" id="import-target" value={targetId}
            onChange={(event) => { setReplacePending(false); setTargetId(event.target.value); }}>
            <option value="">{t("upload.new")}</option>
            <optgroup label={t("upload.append")}>
              {found.map((doc) => (
                <option key={doc.id} value={doc.id}>
                  {[doc.title, doc.business_domain, doc.id.slice(0, 8)].filter(Boolean).join(" / ")}
                </option>
              ))}
            </optgroup>
          </select>
          <span className="muted">{t("ux.selectTarget")}</span>
        </label>
        {target ? (
          <div className="stack-sm">
            <strong>{target.title}</strong>
            <span>{t(("docType." + target.doc_type) as MessageKey)} / {target.business_domain ?? "—"}</span>
            <RevisionGuard target={target} checked={replacePending} onChange={setReplacePending} />
          </div>
        ) : (
          <>
            <label className="field">
              <span className="label">{t("documents.colTitle")}</span>
              <input className="input" id="import-title" value={title} onChange={(event) => setTitle(event.target.value)} required />
            </label>
            <label className="field">
              <span className="label">{t("document.docType")}</span>
              <select className="select" id="import-doc-type" value={docType}
                onChange={(event) => setDocType(event.target.value as DocType)} required>
                <option value="">{t("upload.chooseType")}</option>
                {DOC_TYPES.map((type) => (
                  <option key={type} value={type}>{t(("docType." + type) as MessageKey)}</option>
                ))}
              </select>
            </label>
            <label className="field">
              <span className="label">{t("document.domain")} ({t("upload.optional")})</span>
              <input className="input" id="import-domain" value={domain} onChange={(event) => setDomain(event.target.value)} />
            </label>
          </>
        )}
        <label className="field">
          <span className="label">{t("document.revisionSource")} ({t("upload.optional")})</span>
          <input className="input" id="import-source" value={source} onChange={(event) => setSource(event.target.value)} />
        </label>
        <button className="btn btn-primary" type="submit" disabled={!valid || loading}>
          {targetId ? t("upload.append") : t("upload.new")}
        </button>
      </form>
    </Modal>
  );
}
