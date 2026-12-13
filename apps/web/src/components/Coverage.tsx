import { useT, type MessageKey } from "../i18n";
import type { JobResponse } from "../lib/types";

interface Coverage {
  units_total: number;
  units_without_text: number;
  uncached_formula_count: number;
  skipped_hidden_sheets: number;
  unmapped_ranges?: number;
  warnings: { code: string; locator: Record<string, unknown> }[];
  warnings_total?: number;
  warnings_truncated?: boolean;
  needs_review: boolean;
}

const labels: Record<string, MessageKey> = {
  TEXT_NOT_EXTRACTED: "ux.noText",
  NO_CACHED_VALUE: "ux.noValue",
  HIDDEN_SHEET_EXCLUDED: "ux.hidden",
  REGION_TEXT_NOT_EXTRACTED: "ux.unmapped",
};

export function coverageOf(job: JobResponse) {
  return (job.progress as { coverage?: Coverage | null }).coverage;
}

export function CoverageNote({ job }: { job: JobResponse }) {
  return <ExtractionNote source={{coverage: coverageOf(job)}} />;
}

export function ExtractionNote({ source, showUnknown = false }: {
  source: object; showUnknown?: boolean;
}) {
  const { t } = useT();
  const coverage = (source as {coverage?: Coverage | null}).coverage;
  if (showUnknown && coverage?.needs_review == null) {
    return <span className="muted extraction-unknown">{t("daily.unknown")}</span>;
  }
  if (!coverage?.needs_review) return null;
  return <details className="coverage-note">
    <summary>{t("ux.review")} · {t("ux.coverage", {
      empty: coverage.units_without_text, total: coverage.units_total,
      formula: coverage.uncached_formula_count, hidden: coverage.skipped_hidden_sheets,
    })}{!!coverage.unmapped_ranges && <> · {t("ux.unmapped")} {coverage.unmapped_ranges}</>}</summary>
    <p>{t("ux.checkOriginal")}</p>
    {coverage.warnings_truncated && <p>{t("ux.sample", {
      shown: coverage.warnings?.length ?? 0, total: coverage.warnings_total,
    })}</p>}
    <ul>{coverage.warnings?.map(({ code, locator }, index) => (
      <li key={index}>
        {Object.hasOwn(labels, code) ? t(labels[code]) : code} · {[
          locator.page && t("search.page") + " " + locator.page,
          locator.slide && t("search.slide") + " " + locator.slide,
          locator.sheet, locator.range, locator.cell, locator.section,
        ].filter(Boolean).join(" / ")}
      </li>
    ))}</ul>
  </details>;
}
