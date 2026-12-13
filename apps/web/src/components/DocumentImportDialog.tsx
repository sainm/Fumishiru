import { useState, type FormEvent } from "react";
import { useT, type MessageKey } from "../i18n";
import { DOC_TYPES, type DocType, type DocumentSummary, type RegisterDocumentRequest } from "../lib/types";
import { Modal, ErrorNotice } from "./ui";
import { listDocuments } from "../lib/api";
import { useAsyncAction } from "../lib/useAsyncAction";

export type ImportTarget = Pick<DocumentSummary, "id" | "title" | "business_domain" | "doc_type">;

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
  const [query, setQuery] = useState(initial?.title ?? "");
  const [found, setFound] = useState<ImportTarget[]>(initial ? [initial] : documents);
  const [cursor, setCursor] = useState<string | null>(null);
  const [applied, setApplied] = useState("");
  const { loading, error, run } = useAsyncAction();

  function lookup(next?: string) {
    const q = next ? applied : query.trim();
    if (!next) {
      setTargetId("");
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
  const valid = targetId ? !!target : !!title.trim() && !!docType;

  function submit(event: FormEvent) {
    event.preventDefault();
    const type = target?.doc_type ?? docType;
    if (!valid || !type) return;
    onConfirm({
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
            onChange={(event) => setTargetId(event.target.value)}>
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
            <span className="muted">{t("upload.revisionHint")}</span>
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
