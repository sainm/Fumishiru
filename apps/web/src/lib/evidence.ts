import type { MessageKey } from "../i18n";
import { asLocator, type EvidenceResponse, type PdfLocator } from "./types";

type Translate = (key: MessageKey, options?: Record<string, unknown>) => string;

export function locationLabel(locator: PdfLocator, t: Translate): string {
  switch (locator.kind) {
    case "pdf": {
      if (!locator.page) break;
      const end = locator.page_end && locator.page_end !== locator.page ? "–" + locator.page_end : "";
      return t("search.page") + " " + locator.page + end;
    }
    case "xlsx":
      if (locator.sheet) return [locator.sheet, locator.range ?? locator.anchor_cell].filter(Boolean).join(" ");
      break;
    case "pptx": {
      if (!locator.slide) break;
      const ids = locator.shape_ids?.join(", ") || locator.shape_id;
      return [t("search.slide") + " " + locator.slide, ids && t("evidence.shape") + " " + ids]
        .filter(Boolean).join(" / ");
    }
    case "docx": {
      const rows = locator.row_start && [locator.row_start, locator.row_end].filter(Boolean).join("–");
      const parts = [
        ...(locator.section_path ?? []),
        locator.paragraph && t("evidence.paragraph") + " " + locator.paragraph,
        locator.table && t("evidence.table") + " " + locator.table,
        rows && t("evidence.rows") + " " + rows,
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
    "section_path", "paragraph", "table", "row_start", "row_end", "slide", "shape_id", "shape_ids"];
  return keys.every((key) => expected[key] == null || JSON.stringify(expected[key]) === JSON.stringify(actual[key]));
}
