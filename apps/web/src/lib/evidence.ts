import type { MessageKey } from "../i18n";
import { asLocator, type EvidenceResponse, type PdfLocator, type RevisionSummary } from "./types";

type Translate = (key: MessageKey, options?: Record<string, unknown>) => string;

function interval(start: number, end?: number) {
  return end != null && end !== start ? start + "–" + end : String(start);
}

const originalExtensions: Record<string, string> = {
  "application/pdf": "pdf",
  "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet": "xlsx",
  "application/vnd.ms-excel.sheet.macroenabled.12": "xlsm",
  "application/vnd.openxmlformats-officedocument.wordprocessingml.document": "docx",
  "application/vnd.openxmlformats-officedocument.presentationml.presentation": "pptx",
};

// The API URL ends in "content"; keep a stable, unique edition identifier
// even for long titles and coincident source revision labels.
export function originalFilename(title: string, version: RevisionSummary) {
  const extension = originalExtensions[version.mime_type.toLowerCase()];
  if (!extension) return undefined;
  const safe = (part: string, limit: number) => Array.from(part.normalize("NFC")
    .replace(/[\p{Cc}\p{Cf}<>:"/\\|?*]/gu, "_").trim().replace(/^[. ]+/, ""))
    .slice(0, limit).join("").replace(/[. ]+$/, "");
  const label = safe(version.source_revision ?? "", 14);
  const stem = safe(title.replace(/\.(?:xlsx|xlsm|pptx|docx|pdf)$/i, ""), 32) || "document";
  return [stem, label, version.id].filter(Boolean).join("_") + "." + extension;
}

export function locationLabel(locator: PdfLocator, t: Translate): string {
  const table = locator.table && t("evidence.table") + " " + locator.table;
  const rows = locator.row_start && t("evidence.rows") + " " + interval(locator.row_start, locator.row_end);
  switch (locator.kind) {
    case "pdf": {
      if (!locator.page) break;
      return t("search.page") + " " + interval(locator.page, locator.page_end);
    }
    case "xlsx":
      if (locator.sheet) return [locator.sheet, locator.range ?? locator.anchor_cell].filter(Boolean).join(" ");
      break;
    case "pptx": {
      if (!locator.slide) break;
      const ids = locator.shape_ids?.join(", ") || locator.shape_id;
      return [t("search.slide") + " " + locator.slide, ids && t("evidence.shape") + " " + ids, table, rows]
        .filter(Boolean).join(" / ");
    }
    case "docx": {
      const parts = [
        ...(locator.section_path ?? []),
        locator.paragraph && t("evidence.paragraph") + " " + interval(locator.paragraph, locator.paragraph_end),
        table, rows,
      ].filter(Boolean);
      if (parts.length) return parts.join(" / ");
    }
  }
  return t("evidence.noLocation");
}

export function matchesEvidence(
  loaded: EvidenceResponse,
  evidenceId: string,
  documentId: string,
  revisionId: string,
  expected?: PdfLocator,
) {
  if (loaded.evidence_id !== evidenceId || loaded.revision_id !== revisionId ||
      loaded.document_id !== documentId) return false;
  const actual = asLocator(loaded.locator);
  if (!actual.kind || !["pdf", "xlsx", "pptx", "docx"].includes(actual.kind)) return false;
  if (!expected) return true;
  // Only compare stable locator fields. Search-only matched_rows are not in the evidence record.
  const keys: (keyof PdfLocator)[] = ["kind", "sheet", "range", "page", "page_end",
    "section_path", "paragraph", "paragraph_end", "table", "row_start", "row_end", "slide", "shape_id", "shape_ids"];
  return keys.every((key) => expected[key] == null || JSON.stringify(expected[key]) === JSON.stringify(actual[key]));
}
