import { useT } from "../i18n";
import type { PdfLocator } from "../lib/types";
import { locationLabel } from "../lib/evidence";

// Region/row evidence is raw TSV, whereas index excerpts may have generated
// headings and separators. Use a table only when the source and locator agree.
function extractedRows(location: PdfLocator, text: string) {
  const range = location.range?.match(/^([A-Z]{1,3})([1-9]\d*)(?::([A-Z]{1,3})([1-9]\d*))?$/i);
  if (location.kind !== "xlsx" || !location.sheet || !range || !text) return null;
  const number = (label: string) => [...label.toUpperCase()].reduce(
    (column, letter) => column * 26 + letter.charCodeAt(0) - 64, 0
  );
  const label = (column: number): string => column > 26
    ? label(Math.floor((column - 1) / 26)) + String.fromCharCode(65 + (column - 1) % 26)
    : String.fromCharCode(64 + column);
  const start = Number(range[2]);
  const end = Number(range[4] ?? range[2]);
  const firstCol = number(range[1]);
  const lastCol = number(range[3] ?? range[1]);
  if (end < start || end > 1048576 || lastCol < firstCol || lastCol > 16384) return null;
  if (Array.isArray(location.rows)) {
    if (start !== location.rows[0] || end !== location.rows[1]) return null;
  } else if (start !== location.row || end !== location.row) {
    return null;
  }
  const width = lastCol - firstCol + 1;
  const rows = text.split(/\r?\n/).map((line) => line.split("\t"));
  // Quoted cells can contain line breaks or tabs. Fall back to the untouched
  // quote when the delimiters would assign any uncertain row or column.
  if (width > 64 || rows.length > 200 || rows.length !== end - start + 1
    || rows.some((row) => row.length !== width)) return null;
  return { columns: Array.from({length: width}, (_, index) => label(firstCol + index)),
    rows: rows.map((cells, index) => ({ row: start + index, cells })) };
}

export function OfficePreview({ location, text, before, after, indexed = false }: {
  location: PdfLocator; text: string; before?: string | null; after?: string | null; indexed?: boolean;
}) {
  const { t } = useT();
  const table = indexed ? null : extractedRows(location, text);
  return <figure className="office-fragment" data-format={location.kind}>
    <figcaption>
      <strong className="evidence-location">{locationLabel(location, t)}</strong>
      <span className="muted">{t(indexed ? "daily.indexExcerpt" : "daily.extracted")}</span>
    </figcaption>
    {before && <p className="muted">{before}</p>}
    {location.kind === "pptx" && location.title && <strong>{location.title}</strong>}
    {table ? <>
      <div className="range-scroll" tabIndex={0} role="region" aria-label={locationLabel(location, t)}>
      <table className="range-preview">
        <thead><tr><th>{t("evidence.rows")}</th>{table.columns.map((column) => <th scope="col" key={column}>{column}</th>)}</tr></thead>
        <tbody>{table.rows.map(({row, cells}) => <tr key={row}>
          <th scope="row">{row}</th>{cells.map((content, index) => <td key={table.columns[index]}>{content}</td>)}
        </tr>)}</tbody>
      </table>
      </div>
      <details><summary>{t("search.quote")}</summary><blockquote className="quote">{text}</blockquote></details>
    </> : text ? <blockquote className="quote">{text}</blockquote> : null}
    {after && <p className="muted">{after}</p>}
  </figure>;
}
