/** PDF.js offsets are UTF-16 units, not Rust extraction byte offsets.
 * Only a complete unique quote or unambiguous contextual match is usable. */
export function findQuote(text: string, quote: string, before: string, after: string): number {
  if (!quote) return -1;
  const first = text.indexOf(quote);
  if (first < 0 || first === text.lastIndexOf(quote)) return first;
  const full = before + quote + after;
  const index = text.indexOf(full);
  return index >= 0 && index === text.lastIndexOf(full) ? index + before.length : -1;
}
