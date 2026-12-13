import { useState, type FormEvent } from "react";
import { useT, type MessageKey } from "../i18n";
import { DOC_TYPES, type DocType, type DocumentSummary, type RegisterDocumentRequest } from "../lib/types";
import { Modal } from "./ui";

export type ImportMetadata = Omit<RegisterDocumentRequest, "object_key" | "mime_type">;

export function DocumentImportDialog({
  file,
  documents,
  onClose,
  onConfirm,
}: {
  file: File;
  documents: DocumentSummary[];
  onClose: () => void;
  onConfirm: (metadata: ImportMetadata, targetId: string) => void;
}) {
  const { t } = useT();
  const [targetId, setTargetId] = useState("");
  const [title, setTitle] = useState(file.name.replace(/\.(pdf|xlsx|xlsm|docx|pptx)$/i, ""));
  const [docType, setDocType] = useState<DocType | "">("");
  const [domain, setDomain] = useState("");
  const [source, setSource] = useState("");
  const target = documents.find((doc) => doc.id === targetId);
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
        <label className="field">
          <span className="label">{t("upload.target")}</span>
          <select className="select" id="import-target" value={targetId}
            onChange={(event) => setTargetId(event.target.value)}>
            <option value="">{t("upload.new")}</option>
            <optgroup label={t("upload.append")}>
              {documents.map((doc) => (
                <option key={doc.id} value={doc.id}>
                  {[doc.title, doc.business_domain, doc.id.slice(0, 8)].filter(Boolean).join(" / ")}
                </option>
              ))}
            </optgroup>
          </select>
          <span className="muted">{t("upload.targetHint")}</span>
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
        <button className="btn btn-primary" type="submit" disabled={!valid}>
          {targetId ? t("upload.append") : t("upload.new")}
        </button>
      </form>
    </Modal>
  );
}
